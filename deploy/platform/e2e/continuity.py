#!/usr/bin/env python3
"""Measure recovery time and data-loss window of a platform e2e suite and write a result record.

`client-log` reads the log of a client that writes one row per second and prints, for an outage
that started at a given time, the last write acknowledged before it and the first one after it.
`record` turns the measured times into a record that matches
fixtures/continuity/result-v1.schema.json and exits 1 when a value exceeds its target.
`sign` signs every record in a directory with `cosign sign-blob` into `<record>.sigstore.json`,
which `baukit evidence` verifies before it puts the record into a release's evidence archive.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import re
import sys
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path

SCHEMA = "baukit.continuity-result/v1"
BUNDLE_SUFFIX = ".sigstore.json"
REPO_ROOT = Path(__file__).resolve().parents[3]
EXCEEDED_EXIT = 1
CLIENT_OK = re.compile(r"\bok (?P<id>\d+) (?P<epoch>\d+(?:\.\d+)?)$")


@dataclass(frozen=True)
class Write:
    row_id: int
    epoch: float


def acknowledged_writes(lines: list[str]) -> list[Write]:
    writes = []
    for line in lines:
        match = CLIENT_OK.search(line.strip())
        if match:
            writes.append(Write(int(match["id"]), float(match["epoch"])))
    return writes


def around_outage(writes: list[Write], outage_start: float) -> tuple[Write, Write]:
    """The last acknowledged write at or before `outage_start` and the first one after it."""
    before = [write for write in writes if write.epoch <= outage_start]
    after = [write for write in writes if write.epoch > outage_start]
    if not before:
        raise ValueError("the client acknowledged no write before the outage")
    if not after:
        raise ValueError("the client acknowledged no write after the outage")
    return max(before, key=lambda write: write.epoch), min(after, key=lambda write: write.epoch)


def timestamp(epoch: float) -> str:
    return (
        datetime.fromtimestamp(epoch, UTC).isoformat(timespec="milliseconds").replace("+00:00", "Z")
    )


def objective(target: float, achieved: float) -> dict[str, float | bool]:
    return {
        "target_seconds": target,
        "achieved_seconds": round(achieved, 3),
        "met": achieved <= target,
    }


@dataclass(frozen=True)
class Measurement:
    suite: str
    cluster: str
    outage_start: float
    recovered_at: float
    last_acknowledged_write: float
    last_recovered_write: float
    rto_target_seconds: float
    rpo_target_seconds: float


def build_record(measurement: Measurement) -> dict[str, object]:
    if measurement.recovered_at < measurement.outage_start:
        raise ValueError("recovery cannot end before the outage started")
    if measurement.last_recovered_write > measurement.last_acknowledged_write:
        raise ValueError("the recovered write is newer than the last acknowledged one")
    rto = objective(
        measurement.rto_target_seconds, measurement.recovered_at - measurement.outage_start
    )
    rpo = objective(
        measurement.rpo_target_seconds,
        measurement.last_acknowledged_write - measurement.last_recovered_write,
    )
    return {
        "schema": SCHEMA,
        "suite": measurement.suite,
        "cluster": measurement.cluster,
        "outage_started_at": timestamp(measurement.outage_start),
        "recovered_at": timestamp(measurement.recovered_at),
        "last_acknowledged_write_at": timestamp(measurement.last_acknowledged_write),
        "last_recovered_write_at": timestamp(measurement.last_recovered_write),
        "rto": rto,
        "rpo": rpo,
        "passed": bool(rto["met"] and rpo["met"]),
    }


def summary(record: dict[str, object]) -> str:
    lines = []
    for key in ("rto", "rpo"):
        value = record[key]
        if not isinstance(value, dict):
            raise TypeError(f"record field {key} is not an object")
        verdict = "met" if value["met"] else "EXCEEDED"
        lines.append(
            f"{record['suite']} {key.upper()} {value['achieved_seconds']}s, "
            f"target {value['target_seconds']}s: {verdict}"
        )
    return "\n".join(lines)


def client_log_command(args: argparse.Namespace) -> int:
    lines = Path(args.log).read_text(encoding="utf-8").splitlines()
    before, after = around_outage(acknowledged_writes(lines), args.outage_start)
    print(f"{before.row_id} {before.epoch} {after.epoch}")
    return 0


def record_command(args: argparse.Namespace) -> int:
    record = build_record(
        Measurement(
            suite=args.suite,
            cluster=args.cluster,
            outage_start=args.outage_start,
            recovered_at=args.recovered_at,
            last_acknowledged_write=args.last_acknowledged_write,
            last_recovered_write=args.last_recovered_write,
            rto_target_seconds=args.rto_target_seconds,
            rpo_target_seconds=args.rpo_target_seconds,
        )
    )
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(record, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(summary(record))
    print(f"wrote {out}")
    return 0 if record["passed"] else EXCEEDED_EXIT


def run_process(command: list[str]):
    spec = importlib.util.spec_from_file_location(
        "process_runner", REPO_ROOT / "scripts/process_runner.py"
    )
    if spec is None or spec.loader is None:
        raise ValueError("scripts/process_runner.py is missing")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.run_process(command, capture_output=True, text=True)


def unsigned_records(directory: Path) -> list[Path]:
    return sorted(
        path
        for path in directory.glob("*.json")
        if not path.name.endswith(BUNDLE_SUFFIX)
        and not path.with_name(path.name + BUNDLE_SUFFIX).exists()
    )


def sign_command(args: argparse.Namespace) -> int:
    for record in unsigned_records(Path(args.dir)):
        command = [args.cosign, "sign-blob", "--yes", "--key", args.key]
        if args.signing_config:
            command += ["--signing-config", args.signing_config]
        command += ["--bundle", f"{record}{BUNDLE_SUFFIX}", str(record)]
        result = run_process(command)
        if result.returncode != 0:
            raise ValueError(f"signing {record} failed: {result.stderr.strip()}")
        print(f"signed {record}")
    return 0


def parser() -> argparse.ArgumentParser:
    root = argparse.ArgumentParser(description=__doc__)
    commands = root.add_subparsers(dest="command", required=True)
    client_log = commands.add_parser(
        "client-log",
        help="print `<last id before> <its epoch> <first epoch after>` for an outage",
    )
    client_log.add_argument("--log", required=True)
    client_log.add_argument("--outage-start", type=float, required=True)
    client_log.set_defaults(handler=client_log_command)
    record = commands.add_parser(
        "record", help="write the result record; exit 1 on a missed target"
    )
    record.add_argument("--suite", required=True)
    record.add_argument("--cluster", required=True)
    record.add_argument("--out", required=True)
    for name in (
        "outage-start",
        "recovered-at",
        "last-acknowledged-write",
        "last-recovered-write",
        "rto-target-seconds",
        "rpo-target-seconds",
    ):
        record.add_argument(f"--{name}", type=float, required=True)
    record.set_defaults(handler=record_command)
    sign = commands.add_parser("sign", help="sign each unsigned record in a directory with cosign")
    sign.add_argument("--dir", required=True)
    sign.add_argument("--key", required=True, help="cosign key reference: a path or env://NAME")
    sign.add_argument("--signing-config")
    sign.add_argument("--cosign", default="cosign")
    sign.set_defaults(handler=sign_command)
    return root


def main(argv: list[str]) -> int:
    args = parser().parse_args(argv)
    try:
        return int(args.handler(args))
    except ValueError as error:
        print(f"continuity: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
