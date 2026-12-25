"""Print the slowest tests, the slowest steps and the waits of one or more gate runs.

Usage: python3 scripts/gate-report.py .ci-gate [OTHER_LOG_DIR ...]

Each directory is a gate log directory: timings.json, lane logs and tests/<step>/ reports
(JUnit XML and unittest --durations output). cargo test binaries come from the lane logs.
With several directories the step table gets one column per run.
"""

from __future__ import annotations

import html
import json
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path

SLOWEST_TESTS = 50
SLOWEST_STEPS = 30
LOG_PREFIX = re.compile(r"^\[\+\d+(?:\.\d+)?s\] ")
STEP_HEADER = re.compile(r"^==> (\S+)")
CARGO_RUNNING = re.compile(r"^\s*Running (.+?)(?: \(.*\))?$")
CARGO_RESULT = re.compile(r"^test result: .*finished in (\d+(?:\.\d+)?)s")
TESTCASE = re.compile(r"<testcase\b([^>]*?)/?>")
ATTRIBUTE = re.compile(r'([\w:-]+)="([^"]*)"')
UNITTEST_DURATION = re.compile(r"^(\d+(?:\.\d+)?)s\s+(\S+) \((.+)\)$")
MISSING = "-"
NUMBER = re.compile(r"^\d+(?:\.\d+)?$")


@dataclass(frozen=True)
class TestTime:
    run: str
    step: str
    name: str
    seconds: float


@dataclass
class Run:
    label: str
    document: dict = field(default_factory=dict)
    tests: list[TestTime] = field(default_factory=list)

    @property
    def steps(self) -> list[dict]:
        return self.document.get("steps", [])

    @property
    def summary(self) -> dict:
        return self.document.get("run", {})


def read_timings(directory: Path) -> dict:
    try:
        return json.loads((directory / "timings.json").read_text())
    except (OSError, ValueError):
        return {}


def junit_tests(path: Path, label: str, step: str) -> list[TestTime]:
    tests = []
    for match in TESTCASE.finditer(path.read_text(errors="replace")):
        attributes = {key: html.unescape(value) for key, value in ATTRIBUTE.findall(match.group(1))}
        name = " ".join(
            part for part in (attributes.get("classname"), attributes.get("name")) if part
        )
        try:
            seconds = float(attributes.get("time", "0"))
        except ValueError:
            continue
        tests.append(TestTime(label, step, name, seconds))
    return tests


def unittest_tests(path: Path, label: str, step: str) -> list[TestTime]:
    tests = []
    for line in path.read_text(errors="replace").splitlines():
        match = UNITTEST_DURATION.match(line.strip())
        if match:
            tests.append(TestTime(label, step, match.group(3), float(match.group(1))))
    return tests


def report_tests(directory: Path, label: str) -> list[TestTime]:
    tests: list[TestTime] = []
    for path in sorted((directory / "tests").glob("*/*")):
        step = path.parent.name
        if path.suffix == ".xml":
            tests.extend(junit_tests(path, label, step))
        elif path.name.endswith("durations.txt"):
            tests.extend(unittest_tests(path, label, step))
    return tests


def cargo_binaries(log: Path, label: str) -> list[TestTime]:
    """Per test binary time from `cargo test` output: `Running X` up to its `test result:`."""
    tests = []
    step = log.stem
    running: str | None = None
    for raw in log.read_text(errors="replace").splitlines():
        line = LOG_PREFIX.sub("", raw)
        if header := STEP_HEADER.match(line):
            step, running = header.group(1), None
        elif started := CARGO_RUNNING.match(line):
            running = started.group(1)
        elif (result := CARGO_RESULT.match(line)) and running is not None:
            tests.append(TestTime(label, step, f"cargo binary {running}", float(result.group(1))))
            running = None
    return tests


def load_run(directory: Path, label: str) -> Run:
    run = Run(label, read_timings(directory), report_tests(directory, label))
    for log in sorted(directory.glob("*.log")):
        run.tests.extend(cargo_binaries(log, label))
    return run


def table(rows: list[list[str]]) -> list[str]:
    widths = [max(len(row[column]) for row in rows) for column in range(len(rows[0]))]
    return [
        "  "
        + "  ".join(
            cell.rjust(widths[i]) if NUMBER.match(cell) else cell.ljust(widths[i])
            for i, cell in enumerate(row)
        ).rstrip()
        for row in rows
    ]


def slowest_tests(runs: list[Run], limit: int = SLOWEST_TESTS) -> list[str]:
    tests = sorted(
        (test for run in runs for test in run.tests), key=lambda test: (-test.seconds, test.name)
    )[:limit]
    if not tests:
        return ["slowest tests: none recorded"]
    with_run = len(runs) > 1
    rows = [["seconds", "step", *(["run"] if with_run else []), "test"]]
    rows.extend(
        [f"{test.seconds:.2f}", test.step, *([test.run] if with_run else []), test.name]
        for test in tests
    )
    return [f"slowest {len(tests)} tests", *table(rows)]


def step_seconds(step: dict) -> str:
    if step.get("cached"):
        return "cached"
    seconds = step.get("seconds")
    if seconds is None:
        return MISSING
    return f"{seconds}, not tested" if step.get("status") == "not tested" else str(seconds)


def slowest_steps(runs: list[Run], limit: int = SLOWEST_STEPS) -> list[str]:
    by_run = [{step["name"]: step for step in run.steps} for run in runs]
    names = {name for steps in by_run for name in steps}
    if not names:
        return ["slowest steps: no timings.json"]

    def longest(name: str) -> int:
        return max((steps.get(name, {}).get("seconds") or 0 for steps in by_run), default=0)

    ordered = sorted(names, key=lambda name: (-longest(name), name))[:limit]
    rows = [["step", *(run.label for run in runs)]]
    rows.extend(
        [name, *(step_seconds(steps.get(name, {})) for steps in by_run)] for name in ordered
    )
    return ["slowest steps, seconds", *table(rows)]


def wait_cells(step: dict) -> list[str]:
    locks = {**step.get("lock_waits_s", {}), **step.get("lease_waits_s", {})}
    held = ", ".join(f"{name} {seconds}" for name, seconds in sorted(locks.items()) if seconds)
    return [str(step.get("queue_s", 0)), str(step.get("admission_wait_s", 0)), held or MISSING]


def waits(run: Run) -> list[str]:
    summary = run.summary
    pre_gate = summary.get("pre_gate_wait_s")
    lines = [
        f"waits in {run.label}: pre-gate {MISSING if pre_gate is None else pre_gate} s, "
        f"wall {summary.get('wall_s', MISSING)} s"
    ]
    waited = [step for step in run.steps if step.get("queue_s") or step.get("admission_wait_s")]
    if not waited:
        return [*lines, "  no step waited"]
    waited.sort(key=lambda step: (-step.get("queue_s", 0), step["name"]))
    rows = [["step", "queue", "admission", "locks and slots"]]
    rows.extend([step["name"], *wait_cells(step)] for step in waited)
    return [*lines, *table(rows)]


def report(runs: list[Run]) -> list[str]:
    lines = [*slowest_tests(runs), "", *slowest_steps(runs)]
    for run in runs:
        lines.extend(["", *waits(run)])
    return lines


def main(argv: list[str]) -> int:
    if not argv:
        print(__doc__.strip().splitlines()[2], file=sys.stderr)
        return 2
    missing = [name for name in argv if not Path(name).is_dir()]
    if missing:
        print(f"gate-report: not a directory: {', '.join(missing)}", file=sys.stderr)
        return 2
    print("\n".join(report([load_run(Path(name), name) for name in argv])))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
