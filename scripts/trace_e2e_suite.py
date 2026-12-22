#!/usr/bin/env python3
"""Runs the scenarios and design reverts of scripts/trace-e2e.sh for the gate step `trace-e2e`.

Every lane generates one product and runs its scenarios one after another, because they share the
product's Compose project and image build. The lanes run side by side: each product has its own
name and port offset. `--lane` runs one of them, which is how hosted CI splits the step.

A scenario passes when trace-e2e.sh exits 0. For a revert that means its model rejected a trace.
The logs land in OUT/<lane>/, and the traces of a run that did not pass stay there too.
"""

import argparse
import os
import sys
import time
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/trace-e2e.sh"
RESULT_PREFIX = "result="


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
    # Above the offsets generated-fixture-gate.sh gives its flavors.
    port_offset: int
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
        "web",
        "fixture",
        1500,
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
        1600,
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
    Lane(
        "suite-link",
        "suite-link-fixture",
        1700,
        (
            Item("suite-link"),
            Item("suite-link", "suitelink-fresh-prepare"),
            # Needs no suite. It runs here because this lane is the shortest.
            Item("f05"),
            Item("f05", "joblease-attempt"),
        ),
    ),
)

Runner = Callable[[list[str], Path, dict[str, str]], int]


def run_logged(command: list[str], log: Path, env: dict[str, str]) -> int:
    with log.open("w") as output:
        return run_process(command, stdout=output, stderr=output, env=env).returncode


def lane_env(lane: Lane, base: dict[str, str]) -> dict[str, str]:
    env = {**base, "TRACE_E2E_PORT_OFFSET": str(lane.port_offset)}
    # BAUKIT_BIN would replace the CLI of this checkout in the trace check.
    env.pop("BAUKIT_BIN", None)
    return env


def last_reason(log: Path) -> str:
    lines = log.read_text(errors="replace").splitlines()
    reasons = [line.removeprefix(RESULT_PREFIX) for line in lines if line.startswith(RESULT_PREFIX)]
    return reasons[-1] if reasons else next((line for line in reversed(lines) if line), "no output")


def run_lane(lane: Lane, work: Path, out: Path, run: Runner, base: dict[str, str]) -> list[Result]:
    logs = out / lane.name
    logs.mkdir(parents=True, exist_ok=True)
    env = lane_env(lane, base)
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


def main(argv: list[str] | None = None, run: Runner = run_logged) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, required=True, help="directory for the products")
    parser.add_argument("--out", type=Path, required=True, help="directory for logs and traces")
    parser.add_argument("--lane", choices=[lane.name for lane in LANES], help="run only this lane")
    args = parser.parse_args(argv)
    lanes = [lane for lane in LANES if args.lane in (None, lane.name)]
    work, out = args.work.resolve(), args.out.resolve()
    with ThreadPoolExecutor(max_workers=len(lanes)) as pool:
        futures = [pool.submit(run_lane, lane, work, out, run, dict(os.environ)) for lane in lanes]
        results = [result for future in futures for result in future.result()]
    report(table(results))
    write_counts(os.environ.get("BAUKIT_GATE_COUNTS"), results)
    return 1 if any(result.status != 0 for result in results) else 0


if __name__ == "__main__":
    sys.exit(main())
