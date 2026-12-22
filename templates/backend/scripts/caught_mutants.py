"""Tells which mutants the tests caught. A failed test counts only when it passes without them.

The test runs of a mutation run share one PostgreSQL server. A test that leaves something behind on
it, such as a role, can fail for every mutant after the first, whatever the mutant changes.
"""

from __future__ import annotations

import json
import re
import sys
from collections.abc import Callable, Iterable
from dataclasses import dataclass
from pathlib import Path

# What cargo-mutants exits with when the unmutated tests fail.
BASELINE_FAILED = 4
# A test that fails on every second run only shows that when it runs twice.
UNMUTATED_RUNS = 2
NEXTEST_TEST_RUN_FAILED = 100
NEXTEST_BUILD_FAILED = 101
CAUGHT = "CaughtMutant"
# cargo-mutants sets the same two for its test runs.
INSTA_ENVIRONMENT = {"INSTA_UPDATE": "no", "INSTA_FORCE_PASS": "0"}
ANSI_STYLE = re.compile(r"\x1b\[[0-9;]*m")
# nextest aligns a status to 12 columns. It indents what a test printed, so that never matches.
TEST_STATUS = re.compile(
    r"^(?=.{12} \[) *(?P<status>[A-Z][A-Z0-9 +-]*?) \[[ >\d.]+s\] "
    r"(?:\[ *\d+/\d+\] )?(?:\( *\d+/\d+\) )?(?P<binary>\S+) (?P<test>\S+)$",
    re.MULTILINE,
)
TEST_PASSED = {"PASS", "LEAK"}
# `--max-fail=1:immediate` ends the tests that still run with SIGTERM. The mutant did not fail them.
TEST_FAILED = re.compile(r"FAIL|FAIL \+ LEAK|XFAIL|LEAK-FAIL|TIMEOUT|ABORT.*|SIG(?!TERM$)[A-Z0-9]+")
# nextest's binary id and the name of the test in it.
Test = tuple[str, str]
# Runs a test command on the unmutated code: its exit status, None out of time, and its output.
RunTests = Callable[[list[str]], tuple[int | None, str]]


@dataclass(frozen=True)
class Caught:
    """Why cargo-mutants calls a mutant caught: the tests that failed, or a build that did."""

    command: list[str]
    failed: set[Test]
    build_failed: bool


def test_results(log: str) -> tuple[set[Test], set[Test]]:
    """The tests that passed and those that failed in nextest's output, by binary id and name."""
    passed, failed = set(), set()
    for line in TEST_STATUS.finditer(ANSI_STYLE.sub("", log)):
        test = (line["binary"], line["test"])
        if line["status"] in TEST_PASSED:
            passed.add(test)
        elif TEST_FAILED.fullmatch(line["status"]):
            failed.add(test)
    return passed, failed


def mutant_name(outcome: dict) -> str | None:
    scenario = outcome.get("scenario")
    return scenario["Mutant"]["name"] if isinstance(scenario, dict) else None


def caught_mutants(path: Path) -> dict[str, Caught]:
    """The caught mutants of an outcomes.json by name, with what their logs say."""
    if not path.is_file():
        return {}
    found = {}
    for outcome in json.loads(path.read_text()).get("outcomes", []):
        if outcome.get("summary") != CAUGHT:
            continue
        tests = outcome["phase_results"][-1]
        log = (path.parent / outcome["log_path"]).read_text(errors="replace")
        found[mutant_name(outcome)] = Caught(
            tests["argv"],
            test_results(log)[1],
            tests["process_status"] == {"Failure": NEXTEST_BUILD_FAILED},
        )
    return found


def baseline_ran_no_test(path: Path) -> bool:
    """Whether cargo-mutants accepted an unmutated run in which no test passed.

    nextest fails a run without tests, unless its settings say `no-tests = "pass"`.
    """
    if not path.is_file():
        return False
    for outcome in json.loads(path.read_text()).get("outcomes", []):
        if outcome.get("scenario") == "Baseline" and outcome.get("summary") == "Success":
            log = (path.parent / outcome["log_path"]).read_text(errors="replace")
            return not test_results(log)[0]
    return False


def drop_outcomes(path: Path, names: Iterable[str]) -> None:
    dropped = set(names)
    if not dropped:
        return
    report = json.loads(path.read_text())
    kept = [outcome for outcome in report["outcomes"] if mutant_name(outcome) not in dropped]
    path.write_text(json.dumps({**report, "outcomes": kept}, indent=2) + "\n")


def drop_caught(path: Path) -> None:
    drop_outcomes(path, caught_mutants(path))


def unmutated_command(caught: Iterable[Caught]) -> list[str]:
    """The test command of the mutants, narrowed to the tests that failed."""
    verdicts = list(caught)
    selection = [
        part
        for binary, test in sorted({test for verdict in verdicts for test in verdict.failed})
        for part in ("-E", f"binary_id(={binary}) & test(={test})")
    ] or ["-E", "none()"]
    command = verdicts[0].command
    # nextest refuses --no-fail-fast next to --max-fail.
    limited = any(part.startswith("--max-fail") for part in command)
    every_test = [] if limited else ["--no-fail-fast"]
    repeated = ["--no-tests=pass", "--stress-count", str(UNMUTATED_RUNS)]
    return [*command, *selection, *every_test, *repeated]


def confirm_caught(path: Path, run_tests: RunTests) -> int | None:
    """Drop the verdict of each caught mutant whose failed tests also fail without it.

    Without a test in the baseline, no mutant keeps a verdict. Returns 0 when the unmutated code
    passes, BASELINE_FAILED when it does not, and None when the time ran out.
    """
    if baseline_ran_no_test(path):
        path.write_text(json.dumps({"outcomes": []}) + "\n")
        print("mutants: the unmutated run ran no test, so no mutant has a verdict; the run fails")
        return BASELINE_FAILED
    caught = caught_mutants(path)
    if not caught:
        return 0
    print(f"mutants: running the tests that failed for {len(caught)} mutants without a mutant")
    status, log = run_tests(unmutated_command(caught.values()))
    passed, failed = test_results(log)
    reliable = passed - failed if status is not None else set()
    built = status in (0, NEXTEST_TEST_RUN_FAILED)
    red = status != 0 or bool(failed)
    unproven = [
        name
        for name, verdict in caught.items()
        if not verdict.failed & reliable and not (verdict.build_failed and built)
    ]
    drop_outcomes(path, unproven)
    if status is None:
        print("mutants: no time left to run the failed tests without a mutant")
    elif red:
        print(ANSI_STYLE.sub("", log), file=sys.stderr)
        print(f"mutants: the unmutated tests failed and exited {status}; the run fails")
        for binary, test in sorted(failed):
            print(f"fails without a mutant too: {binary} {test}")
    for name in unproven:
        print(f"no verdict, no failed test is known to pass without the mutant: {name}")
    if status is None:
        return None
    return BASELINE_FAILED if red or unproven else 0
