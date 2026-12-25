#!/usr/bin/env python3
"""Measures the WAL of the shared PostgreSQL with its own settings and with the defaults.

One throwaway container per variant runs the image of deploy/platform/postgres-cluster. Each goes
through an idle phase, a rate-limited pgbench load and a crash with as much WAL to replay as its
settings allow. The archive command compresses with gzip, as the ObjectStore does.

The recovery time is a lower bound: the crash kills PostgreSQL, not the host, so the page cache
stays warm.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import secrets
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

import yaml
from process_runner import run_process
from stop_signals import end_on_stop_signals, run_to_its_end

DOCKER_RETRY = ("bash", str(Path(__file__).resolve().with_name("docker-retry.sh")))
BASE = Path(__file__).resolve().parents[1] / "deploy/platform/postgres-cluster"
WAL_PARAMETERS = ("checkpoint_timeout", "max_wal_size", "wal_compression")
# The settings CNPG adds to every cluster that change how much WAL is written or kept.
CNPG_SETTINGS = {
    "archive_mode": "on",
    "archive_timeout": "5min",
    "full_page_writes": "on",
    "wal_keep_size": "512MB",
    "wal_level": "logical",
    "wal_log_hints": "on",
}
MEMORY = "512m"
BIN = "/usr/lib/postgresql/18/bin"
DATA = "/var/lib/postgresql/measure/data"
ARCHIVE = "/var/lib/postgresql/measure/archive"
LOG = "/var/lib/postgresql/measure/log"
PGBENCH_SCALE = 4
LIGHT_TRANSACTIONS_PER_S = 5
RECOVERY_TIMEOUT_S = 1800
FILL_STEP_S = 5
MAX_FILL_STEPS = 240
# A checkpoint starts after max_wal_size / (1 + checkpoint_completion_target) of WAL.
CHECKPOINT_SPREAD = 1.9
FILL_TARGET = 0.85
MIB = 1024 * 1024
HOUR_S = 3600
REDO_DONE = re.compile(r"redo done at .* elapsed: ([0-9.]+) s")


@dataclass(frozen=True)
class Sample:
    at: float
    wal_bytes: int
    full_page_images: int
    archived_bytes: int


@dataclass(frozen=True)
class Phase:
    """Growth per hour between two samples."""

    wal_mib: float
    archived_mib: float
    full_page_images: float


@dataclass(frozen=True)
class Recovery:
    replayed_mib: float
    redo_s: float
    ready_s: float


def documents(path: Path, kind: str) -> dict:
    return next(doc for doc in yaml.safe_load_all(path.read_text()) if doc["kind"] == kind)


def pinned_image(base: Path) -> str:
    return documents(base / "image-catalog.yaml", "ImageCatalog")["spec"]["images"][0]["image"]


def variants(base: Path) -> dict[str, dict[str, str]]:
    """The defaults, the shipped settings, and the shipped ones without compression."""
    shipped = documents(base / "cluster.yaml", "Cluster")["spec"]["postgresql"]["parameters"]
    wal = {name: shipped[name] for name in WAL_PARAMETERS if name in shipped}
    without_compression = {k: v for k, v in wal.items() if k != "wal_compression"}
    return {"defaults": {}, "no-compression": without_compression, "shipped": wal}


def phase(before: Sample, after: Sample) -> Phase:
    hours = (after.at - before.at) / HOUR_S
    return Phase(
        wal_mib=(after.wal_bytes - before.wal_bytes) / MIB / hours,
        archived_mib=(after.archived_bytes - before.archived_bytes) / MIB / hours,
        full_page_images=(after.full_page_images - before.full_page_images) / hours,
    )


def redo_seconds(log: str) -> float:
    """The duration of the last replay in a server log."""
    found = REDO_DONE.findall(log)
    if not found:
        raise ValueError("the server log has no 'redo done' line, so nothing was replayed")
    return float(found[-1])


class Server:
    def __init__(self, variant: str, image: str, settings: dict[str, str]) -> None:
        self.name = f"baukit-measure-wal-{os.getpid()}-{secrets.token_hex(4)}-{variant}"
        self.image = image
        self.settings = settings

    def shell(self, script: str) -> str:
        command = ["docker", "exec", self.name, "bash", "-euo", "pipefail", "-c", script]
        done = run_process(command, capture_output=True, text=True)
        if done.returncode != 0:
            raise RuntimeError(f"{self.name}: {script}\n{done.stdout}{done.stderr}")
        return done.stdout.strip()

    def query(self, sql: str) -> str:
        return self.shell(f'{BIN}/psql -h /tmp -U postgres -XAtc "{sql}"')

    def start(self) -> None:
        self.shell(f"{BIN}/pg_ctl -D {DATA} -l {LOG} -w -t {RECOVERY_TIMEOUT_S} start")

    def create(self) -> None:
        run = [*DOCKER_RETRY, "docker", "run", "-d", "--init", "--name", self.name]
        run += ["--memory", MEMORY]
        run += ["--label", "baukit.measure-postgres-wal=true", "--network", "none"]
        run += ["--entrypoint", "sleep", self.image, "infinity"]
        run_process(run, check=True, stdout=subprocess.DEVNULL)
        settings = CNPG_SETTINGS | self.settings
        lines = [f"{name} = '{value}'" for name, value in settings.items()]
        lines += [f"archive_command = 'gzip -c %p > {ARCHIVE}/%f.gz'"]
        lines += ["listen_addresses = ''", "unix_socket_directories = '/tmp'"]
        config = "\n".join(lines)
        self.shell(
            f"mkdir -p {ARCHIVE} && {BIN}/initdb -D {DATA} -U postgres -A trust --data-checksums\n"
            f"cat >>{DATA}/postgresql.conf <<'CONF'\n{config}\nCONF"
        )
        self.start()
        self.shell(f"{BIN}/pgbench -h /tmp -U postgres -i -q -s {PGBENCH_SCALE} postgres")

    def remove(self) -> None:
        run_to_its_end(["docker", "rm", "-f", "-v", self.name], capture_output=True)

    def sample(self) -> Sample:
        self.query("select pg_switch_wal()")
        self.wait_for_archive()
        wal_bytes, images = self.query("select wal_bytes, wal_fpi from pg_stat_wal").split("|")
        archived = self.shell(f"cat {ARCHIVE}/* | wc -c")
        return Sample(time.monotonic(), int(wal_bytes), int(images), int(archived))

    def wait_for_archive(self) -> None:
        for _ in range(MAX_FILL_STEPS):
            if not self.shell(f"find {DATA}/pg_wal/archive_status -name '*.ready'"):
                return
            time.sleep(1)
        raise RuntimeError(f"{self.name}: WAL files are still waiting for the archive")

    def measure_phase(self, run: str) -> Phase:
        self.query("checkpoint")
        before = self.sample()
        self.shell(run)
        return phase(before, self.sample())

    def replay_distance(self) -> int:
        sql = "select pg_current_wal_insert_lsn() - redo_lsn from pg_control_checkpoint()"
        return int(self.query(sql))

    def measure_recovery(self) -> Recovery:
        limit = int(self.query("select setting from pg_settings where name = 'max_wal_size'")) * MIB
        self.query("checkpoint")
        distance = 0
        for _ in range(MAX_FILL_STEPS):
            distance = self.replay_distance()
            if distance >= limit / CHECKPOINT_SPREAD * FILL_TARGET:
                break
            self.shell(f"{BIN}/pgbench -h /tmp -U postgres -n -c 4 -T {FILL_STEP_S} postgres")
        self.shell(f"{BIN}/pg_ctl -D {DATA} -m immediate -w stop")
        started = time.monotonic()
        self.start()
        ready_s = time.monotonic() - started
        return Recovery(distance / MIB, redo_seconds(self.shell(f"cat {LOG}")), ready_s)


def measure_load(server: Server, idle_s: int, light_s: int) -> dict[str, Phase]:
    server.create()
    load = f"{BIN}/pgbench -h /tmp -U postgres -n -c 2 -R {LIGHT_TRANSACTIONS_PER_S}"
    return {
        "idle": server.measure_phase(f"sleep {idle_s}"),
        "light": server.measure_phase(f"{load} -T {light_s} postgres"),
    }


def measure(servers: dict[str, Server], idle_s: int, light_s: int) -> dict[str, dict]:
    """Loads run side by side, because their rate is fixed. Recoveries run one at a time."""
    with ThreadPoolExecutor(len(servers)) as pool:
        loads = {
            name: pool.submit(measure_load, server, idle_s, light_s)
            for name, server in servers.items()
        }
        phases = {name: load.result() for name, load in loads.items()}
    return {
        name: {
            "settings": server.settings,
            **{key: vars(value) for key, value in phases[name].items()},
            "recovery": vars(server.measure_recovery()),
        }
        for name, server in servers.items()
    }


def table(results: dict[str, dict]) -> str:
    header = (
        f"{'variant':<16}{'phase':<7}{'WAL MiB/h':>11}{'archive MiB/h':>15}{'page images/h':>15}"
    )
    lines = [header]
    for name, result in results.items():
        for key in ("idle", "light"):
            row = result[key]
            lines.append(
                f"{name:<16}{key:<7}{row['wal_mib']:>11.1f}{row['archived_mib']:>15.1f}"
                f"{row['full_page_images']:>15.0f}"
            )
    for name, result in results.items():
        row = result["recovery"]
        lines.append(
            f"{name:<16}replayed {row['replayed_mib']:.0f} MiB in {row['redo_s']:.1f} s, "
            f"accepted connections after {row['ready_s']:.1f} s"
        )
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--idle-seconds", type=int, default=1800)
    parser.add_argument("--light-seconds", type=int, default=3600)
    parser.add_argument("--json", type=Path, help="also write the results to this file")
    args = parser.parse_args()
    end_on_stop_signals()
    image = pinned_image(BASE)
    servers = {name: Server(name, image, wal) for name, wal in variants(BASE).items()}
    try:
        results = measure(servers, args.idle_seconds, args.light_seconds)
    finally:
        for server in servers.values():
            server.remove()
    if args.json:
        args.json.write_text(json.dumps(results, indent=2) + "\n")
    print(table(results))
    return 0


if __name__ == "__main__":
    sys.exit(main())
