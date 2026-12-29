#!/usr/bin/env python3
"""Runs the scenarios and design reverts of scripts/trace-e2e.sh for the gate steps `trace-<lane>`.

Every lane generates one product and runs its scenarios one after another, because they share the
product's Compose project and image build. The lanes run side by side: each product has its own
name and a port offset that is free on this host, so two checkouts can run the suite at once.
`--lane` runs one of them. The gate has one step for each lane.

A scenario passes when trace-e2e.sh exits 0. For a revert that means its model rejected a trace at
the event the script names for it. The logs land in OUT/<lane>/, and the traces of a run that did
not pass stay there too. SIGINT and SIGTERM end the running scenarios, which remove their
containers, and no other starts. A second suite with a lane that already runs in the same WORK
stops at once.
"""

import argparse
import contextlib
import fcntl
import os
import signal
import socket
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Iterable, Iterator
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass
from pathlib import Path

from process_runner import start_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/trace-e2e.sh"
RESULT_PREFIX = "result="
# The ports trace-e2e.sh binds on the host at offset 0: PostgreSQL, Redis, API, Keycloak, the
# suite-link peer, operations and the fake provider.
HOST_PORTS = (5432, 6379, 8080, 8081, 8098, 9090, 18081)
# Above the offsets generated-fixture-gate.sh gives its flavors. Offsets of one range never meet:
# HOST_PORTS holds no two ports that differ by a multiple of 100 below 10000.
PORT_OFFSETS = range(1500, 11500, 100)
STOPPED_ONCE = "--stopped-once"
RUN = (sys.executable, str(Path(__file__).resolve()), STOPPED_ONCE)
POLL_SECONDS = 0.1
# trace-e2e.sh removes its containers after a signal.
STOP_GRACE_SECONDS = 120
# Field 22 of proc_pid_stat(5), counted from field 3.
START_TIME_AFTER_THE_NAME = 19
# Plus the number of the signal, as in a shell. Without one: the suite was stopped before the run.
SIGNAL_EXIT = 128


@dataclass(frozen=True)
class Item:
    scenario: str
    revert: str | None = None

    @property
    def name(self) -> str:
        return f"{self.scenario}-{self.revert}" if self.revert else self.scenario

    @property
    def expected(self) -> str:
        return "rejected" if self.revert else "accepted"


@dataclass(frozen=True)
class Lane:
    name: str
    fixture: str
    items: tuple[Item, ...]


@dataclass(frozen=True)
class Result:
    lane: str
    item: Item
    status: int
    reason: str
    seconds: float


LANES = (
    Lane(
        "suite-link",
        "suite-link-fixture",
        (
            Item("suite-link"),
            Item("suite-link", "suitelink-fresh-prepare"),
            Item("f05"),
            Item("f05", "joblease-attempt"),
        ),
    ),
    Lane(
        "web",
        "fixture",
        (
            Item("refresh-cancel"),
            Item("refresh-cancel", "bff-inline-refresh"),
            Item("delete-during-sync"),
            Item("delete-during-sync", "erasure-any-not-found"),
            Item("delete-during-sync", "erasure-lock-free-guard"),
            Item("stack"),
        ),
    ),
    Lane(
        "platform",
        "platform-fixture",
        (
            Item("membership-cache"),
            Item("membership-cache", "membership-no-epoch"),
            Item("suite-peer-leaves"),
            Item("sync"),
            Item("two-workers"),
            Item("worker-kill"),
            Item("pg-restart"),
        ),
    ),
)

Runner = Callable[[list[str], Path, dict[str, str]], int]


class ScriptRuns:
    """Runs trace-e2e.sh for the lanes. A stop ends every run and starts no other.

    Each run has its own session, so a Ctrl-C reaches it only through `stop`. `run_stopped_once`
    sends it SIGTERM when this process is killed.
    """

    def __init__(self) -> None:
        self.signal: int | None = None
        self._lock = threading.Lock()
        self._processes: set[subprocess.Popen] = set()
        self._kill_at = 0.0

    def __call__(self, command: list[str], log: Path, env: dict[str, str]) -> int:
        with log.open("w") as output:
            with self._lock:
                if self.signal is not None:
                    output.write("not run, the suite was stopped\n")
                    return SIGNAL_EXIT
                process = start_process(
                    ["setpriv", "--pdeathsig", "USR1", "--", *RUN, *command],
                    stdout=output,
                    stderr=output,
                    env=env,
                    start_new_session=True,
                )
                self._processes.add(process)
            status = self._wait(process)
            with self._lock:
                self._processes.remove(process)
        return status if status >= 0 else SIGNAL_EXIT - status

    def _wait(self, process: subprocess.Popen) -> int:
        while True:
            try:
                return process.wait(timeout=1)
            except subprocess.TimeoutExpired:
                if self.signal is not None and time.monotonic() > self._kill_at:
                    signal_group(process, signal.SIGKILL)

    def stop(self, number: int, _frame: object = None) -> None:
        # A second signal would end the scripts' own cleanup.
        if self.signal is not None:
            return
        self._kill_at = time.monotonic() + STOP_GRACE_SECONDS
        with self._lock:
            self.signal = number
            for process in self._processes:
                signal_group(process, signal.SIGTERM)


def run_stopped_once(command: list[str]) -> int:
    """Runs the command and sends this process group one SIGTERM when the suite dies.

    Linux sends the parent-death signal of `setpriv --pdeathsig` once for every thread of the suite
    that ends. Bash drops its EXIT trap when a second SIGTERM follows the first, and the containers
    of the run would stay. So the suite sets SIGUSR1 as that signal.
    """
    parent_died = False
    stopped_at: float | None = None

    def note_death(_number: int, _frame: object) -> None:
        nonlocal parent_died
        parent_died = True

    def note_stop(_number: int, _frame: object) -> None:
        nonlocal stopped_at
        stopped_at = stopped_at or time.clock_gettime(time.CLOCK_BOOTTIME)

    signal.signal(signal.SIGUSR1, note_death)
    # The command gets the SIGTERM of the group too, and this process returns its status.
    signal.signal(signal.SIGTERM, note_stop)
    process = start_process(command)
    while True:
        try:
            status = process.wait(timeout=POLL_SECONDS)
        except subprocess.TimeoutExpired:
            if stopped_at is not None:
                end_programs_that_missed_the_stop(stopped_at)
            elif parent_died:
                os.killpg(0, signal.SIGTERM)
        else:
            return status if status >= 0 else SIGNAL_EXIT - status


def end_programs_that_missed_the_stop(stopped_at: float) -> None:
    """Sends SIGTERM again to the older programs of this process group that would have died of it.

    Bash loses a signal that reaches its new child before the child runs its program, and then waits
    for that program. The shells catch SIGTERM, so none of them gets a second one.
    """
    for process in Path("/proc").glob("[0-9]*"):
        pid = int(process.name)
        with contextlib.suppress(ProcessLookupError, FileNotFoundError):
            if (
                os.getpgid(pid) == os.getpgrp()
                and started_at((process / "stat").read_text()) <= stopped_at
                and dies_of_sigterm((process / "status").read_text())
            ):
                os.kill(pid, signal.SIGTERM)


def started_at(stat: str) -> float:
    """The start on the boot clock. The program name before it can hold spaces and parentheses."""
    after_the_name = stat.rpartition(")")[2].split()
    return int(after_the_name[START_TIME_AFTER_THE_NAME]) / os.sysconf("SC_CLK_TCK")


def dies_of_sigterm(status: str) -> bool:
    masks = dict(line.split(":", 1) for line in status.splitlines())
    handled = int(masks["SigCgt"], 16) | int(masks["SigIgn"], 16)
    return not handled >> (signal.SIGTERM - 1) & 1


def signal_group(process: subprocess.Popen, number: int) -> None:
    if process.poll() is None:
        os.killpg(process.pid, number)


def is_free(port: int) -> bool:
    with socket.socket() as probe:
        probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            probe.bind(("", port))
        except OSError:
            return False
    return True


@contextmanager
def only_suite_in(work: Path, lanes: Iterable[str]) -> Iterator[None]:
    """Two suites with the same lane in one directory would generate over each other's products."""
    work.mkdir(parents=True, exist_ok=True)
    with ExitStack() as stack:
        for lane in lanes:
            lock = stack.enter_context((work / f"{lane}.lock").open("w"))
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                message = (
                    f"another trace-e2e suite runs in {work} with the lane {lane}; "
                    "pass another --work"
                )
                raise SystemExit(message) from None
        yield


@contextmanager
def free_port_offset(base: dict[str, str]) -> Iterator[int]:
    """An offset whose ports nobody uses. Its lock keeps other runs of this user away from it."""
    cache = Path(base.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    locks = cache / "baukit/trace-e2e-ports"
    locks.mkdir(parents=True, exist_ok=True)
    for offset in PORT_OFFSETS:
        with (locks / f"{offset}.lock").open("w") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                continue
            if all(is_free(port + offset) for port in HOST_PORTS):
                yield offset
                return
    raise SystemExit(f"no port offset of {PORT_OFFSETS} is free")


def lane_env(port_offset: int, base: dict[str, str]) -> dict[str, str]:
    env = {**base, "TRACE_E2E_PORT_OFFSET": str(port_offset)}
    # BAUKIT_BIN would replace the CLI of this checkout in the trace check, and one Compose project
    # for all lanes would let them remove each other's containers.
    for name in ("BAUKIT_BIN", "TRACE_E2E_PROJECT"):
        env.pop(name, None)
    return env


def last_reason(log: Path) -> str:
    lines = log.read_text(errors="replace").splitlines()
    reasons = [line.removeprefix(RESULT_PREFIX) for line in lines if line.startswith(RESULT_PREFIX)]
    return reasons[-1] if reasons else next((line for line in reversed(lines) if line), "no output")


def run_lane(lane: Lane, work: Path, out: Path, run: Runner, base: dict[str, str]) -> list[Result]:
    with free_port_offset(base) as port_offset:
        return run_product(lane, work, out, run, lane_env(port_offset, base))


def run_product(
    lane: Lane, work: Path, out: Path, run: Runner, env: dict[str, str]
) -> list[Result]:
    logs = out / lane.name
    logs.mkdir(parents=True, exist_ok=True)
    product = f"trace-{lane.name}"
    parent = work / lane.name
    log = logs / "fixture.log"

    def script(*arguments: str, log: Path) -> int:
        return run(["bash", str(SCRIPT), *arguments], log, env)

    started = time.monotonic()
    status = script(lane.fixture, str(parent), product, log=log)
    seconds = time.monotonic() - started
    report(f"[{lane.name}] {lane.fixture}: exit {status}, {seconds:.0f} s")
    if status != 0:
        reason = f"{lane.fixture} failed: {last_reason(log)}"
        return [Result(lane.name, item, status, reason, 0) for item in lane.items]
    return [run_item(lane, item, parent / product, script, logs) for item in lane.items]


def run_item(
    lane: Lane, item: Item, product: Path, script: Callable[..., int], logs: Path
) -> Result:
    log = logs / f"{item.name}.log"
    revert = [item.revert] if item.revert else []
    started = time.monotonic()
    status = script("run", str(product), str(logs / item.name), item.scenario, *revert, log=log)
    result = Result(lane.name, item, status, last_reason(log), time.monotonic() - started)
    report(f"[{lane.name}] {item.name}: exit {status}, {result.seconds:.0f} s, {result.reason}")
    return result


def report(line: str) -> None:
    print(line, flush=True)


def table(results: list[Result]) -> str:
    rows = [("scenario", "revert", "expected", "exit", "seconds", "result")]
    rows += [
        (
            result.item.scenario,
            result.item.revert or "-",
            result.item.expected,
            str(result.status),
            f"{result.seconds:.0f}",
            result.reason,
        )
        for result in results
    ]
    widths = [max(len(row[column]) for row in rows) for column in range(len(rows[0]))]
    return "\n".join(
        "  ".join(cell.ljust(width) for cell, width in zip(row, widths, strict=True)).rstrip()
        for row in rows
    )


def write_counts(path: str | None, results: list[Result]) -> None:
    if path is None:
        return
    reverts = sum(1 for result in results if result.item.revert)
    with Path(path).open("a") as counts:
        counts.write(f"checked {len(results) - reverts} trace scenarios\n")
        if reverts:
            counts.write(f"checked {reverts} design reverts\n")


def main(argv: list[str] | None = None, run: Runner | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, required=True, help="directory for the products")
    parser.add_argument("--out", type=Path, required=True, help="directory for logs and traces")
    parser.add_argument("--lane", choices=[lane.name for lane in LANES], help="run only this lane")
    args = parser.parse_args(argv)
    lanes = [lane for lane in LANES if args.lane in (None, lane.name)]
    work, out = args.work.resolve(), args.out.resolve()
    with only_suite_in(work, [lane.name for lane in lanes]):
        return run_lanes(lanes, work, out, run)


def run_lanes(lanes: list[Lane], work: Path, out: Path, run: Runner | None) -> int:
    runs = ScriptRuns()
    for number in (signal.SIGINT, signal.SIGTERM):
        signal.signal(number, runs.stop)
    with ThreadPoolExecutor(max_workers=len(lanes)) as pool:
        futures = [
            pool.submit(run_lane, lane, work, out, run or runs, dict(os.environ)) for lane in lanes
        ]
        results = [result for future in futures for result in future.result()]
    report(table(results))
    if runs.signal is not None:
        report(f"stopped by {signal.Signals(runs.signal).name}")
        return SIGNAL_EXIT + runs.signal
    write_counts(os.environ.get("BAUKIT_GATE_COUNTS"), results)
    return 1 if any(result.status != 0 for result in results) else 0


if __name__ == "__main__":
    if sys.argv[1:2] == [STOPPED_ONCE]:
        sys.exit(run_stopped_once(sys.argv[2:]))
    sys.exit(main())
