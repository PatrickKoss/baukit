"""Gate run records: timings.json, step-relative lane log prefixes and lane budgets.

`python3 gate_timing.py prefix STARTED` copies stdin to stdout and starts each line with the
seconds since STARTED, a `time.monotonic()` reading, as `[+12.3s] `. gate.py pipes every
step's output through it and passes the step's start, so the prefixer's own startup does not count.
"""

from __future__ import annotations

import json
import os
import signal
import sys
import time
from collections.abc import Callable, Mapping
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import BinaryIO

from gate_counts import StepCounts

TIMINGS_JSON = "timings.json"
TIMINGS_VERSION = 1
REQUESTED_AT_VARIABLE = "BAUKIT_GATE_REQUESTED_AT"
TEST_REPORT_VARIABLE = "BAUKIT_GATE_TEST_REPORT_DIR"
TEST_REPORT_DIRECTORY = "tests"
PREFIX_COMMAND = "prefix"


@dataclass
class StepRecord:
    name: str
    lane: str
    cached: bool = False
    status: str = "not run"
    queue_s: int = 0
    admission_wait_s: int = 0
    lock_waits_s: dict[str, int] = field(default_factory=dict)
    lease_waits_s: dict[str, int] = field(default_factory=dict)
    cores: int | None = None
    started_at: float | None = None
    ended_at: float | None = None
    seconds: int | None = None
    exit_code: int | None = None
    counts: StepCounts | None = None
    hosts: list[str] = field(default_factory=list)
    rerun_jobs: dict[str, int] = field(default_factory=dict)


@dataclass(frozen=True)
class RunRecord:
    mode: str
    base: str | None
    selected: list[str]
    started_at: float
    wall_s: int
    pre_gate_wait_s: float | None
    host: str | None
    lane_seconds: dict[str, int]


@dataclass(frozen=True)
class LaneBudget:
    seconds: int | None
    enforce: bool


def pre_gate_wait(environment: Mapping[str, str], started_at: float) -> float | None:
    """Seconds between the caller's request (BAUKIT_GATE_REQUESTED_AT) and the gate's start."""
    raw = environment.get(REQUESTED_AT_VARIABLE, "").strip()
    if not raw:
        return None
    try:
        requested = float(raw)
    except ValueError:
        return None
    return round(max(0.0, started_at - requested), 1)


def write_timings(path: Path, run: RunRecord, steps: list[StepRecord]) -> None:
    document = {
        "version": TIMINGS_VERSION,
        "run": asdict(run),
        "steps": [asdict(step) for step in steps],
    }
    scratch = path.with_name(path.name + ".tmp")
    scratch.write_text(json.dumps(document, indent=2) + "\n")
    os.replace(scratch, path)


def prefix_lines(
    source: BinaryIO,
    target: BinaryIO,
    started: float,
    clock: Callable[[], float] = time.monotonic,
) -> None:
    for line in iter(source.readline, b""):
        target.write(f"[+{clock() - started:.1f}s] ".encode() + line)
        target.flush()


def lane_budget_table(settings: Mapping) -> object:
    return settings.get("quality", {}).get("lane_budget_seconds", {})


def lane_budget_error(settings: Mapping) -> str | None:
    table = lane_budget_table(settings)
    if not isinstance(table, dict):
        return "gate: quality.lane_budget_seconds must be a table"
    for key, value in table.items():
        if key == "enforce":
            if not isinstance(value, bool):
                return "gate: quality.lane_budget_seconds.enforce must be true or false"
        elif key not in ("full", "affected"):
            return f"gate: quality.lane_budget_seconds has unknown key {key}"
        elif isinstance(value, bool) or not isinstance(value, int) or value <= 0:
            return f"gate: quality.lane_budget_seconds.{key} must be a positive integer"
    return None


def lane_budget(settings: Mapping, mode: str) -> LaneBudget:
    table = lane_budget_table(settings)
    if not isinstance(table, dict):
        return LaneBudget(None, False)
    seconds = table.get(mode)
    return LaneBudget(seconds if isinstance(seconds, int) else None, table.get("enforce") is True)


def lanes_over_budget(lane_seconds: Mapping[str, int], budget: LaneBudget) -> list[str]:
    if budget.seconds is None:
        return []
    return sorted(lane for lane, seconds in lane_seconds.items() if seconds > budget.seconds)


def lane_budget_findings(
    lane_seconds: Mapping[str, int], budget: LaneBudget, mode: str
) -> list[str]:
    if budget.seconds is None:
        return []
    limit = budget.seconds
    consequence = (
        "fails the gate"
        if budget.enforce
        else "does not fail the gate while quality.lane_budget_seconds.enforce is false"
    )
    return [
        f"gate: warning: lane {lane} took {seconds} s, over its {limit} s {mode} lane budget "
        f"by {seconds - limit} s; this {consequence}"
        for lane, seconds in sorted(lane_seconds.items(), key=lambda item: (-item[1], item[0]))
        if seconds > limit
    ]


def lane_budget_verdict(
    lane_seconds: Mapping[str, int], budget: LaneBudget, mode: str
) -> tuple[list[str], list[str]]:
    """Return the findings to print and, when the budget is enforced, the gate failures."""
    findings = lane_budget_findings(lane_seconds, budget, mode)
    over = lanes_over_budget(lane_seconds, budget)
    if not budget.enforce or not over:
        return findings, []
    return findings, [f"lane budget ({', '.join(over)} over {budget.seconds} s)"]


def prefix_start(argv: list[str]) -> float | None:
    match argv:
        case [command, started] if command == PREFIX_COMMAND:
            try:
                return float(started)
            except ValueError:
                return None
        case _:
            return None


def main(argv: list[str]) -> int:
    started = prefix_start(argv)
    if started is None:
        print(f"usage: gate_timing.py {PREFIX_COMMAND} STARTED", file=sys.stderr)
        return 2
    # Ctrl-C reaches the whole foreground group; the step's exit ends this copy instead.
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    prefix_lines(sys.stdin.buffer, sys.stdout.buffer, started)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
