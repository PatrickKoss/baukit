"""Tells which mutants the tests caught. A failed test counts only when it passes without them.

The test runs of a mutation run share one PostgreSQL server. A test that leaves something behind on
it, such as a role, can fail for every mutant after the first, whatever the mutant changes.
"""

from __future__ import annotations

import json
import math
import re
import sys
from collections.abc import Callable, Iterable
from dataclasses import dataclass, field
from pathlib import Path

# What cargo-mutants exits with when the unmutated tests fail.
BASELINE_FAILED = 4
# The failed tests run at least this often without a mutant, and more often while that is cheap.
UNMUTATED_RUNS = 5
MOST_UNMUTATED_RUNS = 100
# The share of the time their mutants took that the further runs may take, and the most seconds.
REPEAT_SHARE = 0.1
REPEAT_SECONDS = 60
DISK_FULL = "No space left on device"
# How cargo, rustc, the linker and sccache report a compiler or linker that ran out of memory. The
# kernel ends it with SIGKILL. The build then exits with 101, as it does after an error in the code.
OUT_OF_MEMORY = re.compile(
    r"^  process didn't exit successfully: .*\(signal: 9, SIGKILL: kill\)$"
    r"|^error: linking with .* failed: signal: 9 "
    r"|^ +(?:= note: )?collect2: fatal error: ld terminated with signal 9 "
    r"|: fatal error: Killed signal terminated program "
    r"|^sccache: .*signal 9\b"
    r"|^(?:rustc-)?LLVM ERROR: out of memory"
    r"|^memory allocation of \d+ bytes failed$",
    re.MULTILINE,
)
UNVIABLE = "Unviable"
NEXTEST_TEST_RUN_FAILED = 100
NEXTEST_BUILD_FAILED = 101
NEXTEST_TEST_LIST_FAILED = 104
NEXTEST_SETUP_SCRIPT_FAILED = 105
CAUGHT = "CaughtMutant"
# cargo-mutants says this when a signal ended the build or the tests.
ENDED_BY_A_SIGNAL = "Failure"
# The exit codes that say something about a mutant. nextest's others name a fault around it, such as
# 4 without a test and 102 without the metadata of the workspace. No test has run after 104 and 105.
# https://github.com/nextest-rs/nextest/blob/cargo-nextest-0.9.140/nextest-metadata/src/exit_codes.rs
MEANINGFUL_EXITS = {
    UNVIABLE: {NEXTEST_BUILD_FAILED},
    CAUGHT: {NEXTEST_TEST_RUN_FAILED, NEXTEST_BUILD_FAILED},
    ENDED_BY_A_SIGNAL: set(),
}
EXIT_CAUSES = {
    NEXTEST_TEST_LIST_FAILED: "nextest could not list the tests",
    NEXTEST_SETUP_SCRIPT_FAILED: "a nextest setup script failed",
}
UNMUTATED_LOG = "unmutated.log"
SHOWN_LOG_LINES = 20
# cargo-mutants sets the same two for its test runs.
INSTA_ENVIRONMENT = {"INSTA_UPDATE": "no", "INSTA_FORCE_PASS": "0"}
# The verdicts come from these lines, so a `status-level` in nextest settings must not hide them.
REPORT_ENVIRONMENT = {"NEXTEST_STATUS_LEVEL": "pass"}
ANSI_STYLE = re.compile(r"\x1b\[[0-9;]*m")
# nextest aligns a status to 12 columns. It indents what a test printed, so that never matches.
TEST_STATUS = re.compile(
    r"^(?=.{12} \[) *(?P<status>[A-Z][A-Z0-9 +-]*?) \[[ >\d.]+s\] "
    r"(?:\[ *\d+/\d+\] )?(?:\( *\d+/\d+\) )?(?P<binary>\S+) (?P<test>\S+)$",
    re.MULTILINE,
)
# With retries nextest names the attempt. Only the line of the last one has the number of the test.
ATTEMPT = re.compile(r"^TRY \d+ ")
SUMMARY = re.compile(
    r"^ +Summary \[ *(?P<seconds>[\d.]+)s\] (?:\S+ tests? run: (?P<passed>\d+) passed)?",
    re.MULTILINE,
)
# nextest says so before it passes the signal on to the tests that still run.
STOPPED_BY_A_SIGNAL = re.compile(r"^ {2}Cancelling due to (?:signal|interrupt)\b", re.MULTILINE)
TEST_PASSED = {"PASS", "LEAK"}
# `--max-fail=1:immediate` ends the tests that still run with SIGTERM. The mutant did not fail them.
TEST_FAILED = re.compile(r"FAIL|FAIL \+ LEAK|XFAIL|LEAK-FAIL|TIMEOUT|ABORT.*|SIG(?!TERM$)[A-Z0-9]+")
# nextest's binary id and the name of the test in it.
Test = tuple[str, str]
# Runs a test command on the unmutated code: its exit status, None when it was stopped, and its
# output. It stops the run early once each of the tests has a result, unless there are none.
RunTests = Callable[[list[str], set[Test]], tuple[int | None, str]]
# nextest takes each of these once. The runs without a mutant set their own.
REPORT_OPTIONS = {"--retries", "--status-level", "--no-tests", "--max-fail"}
FAIL_FAST_FLAGS = {"--fail-fast", "--ff", "--no-fail-fast", "--nff"}
FILTER_OPTIONS = {"-E", "--filterset", "--filter-expr"}


@dataclass(frozen=True)
class Caught:
    """Why cargo-mutants calls a mutant caught: the tests that failed, or a build that did."""

    command: list[str]
    failed: set[Test]
    build_failed: bool
    seconds: float


def test_results(log: str, *, cut_short: bool = False) -> tuple[set[Test], set[Test]]:
    """The tests that passed and those that failed in nextest's output, by binary id and name.

    A run that was `cut_short` stops the tests that still run, which is no failure of theirs. Some
    are killed. Others fail because their container goes first.
    """
    passed, failed = set(), set()
    log = ANSI_STYLE.sub("", log)
    stop = STOPPED_BY_A_SIGNAL.search(log) if cut_short else None
    stopped = stop.start() if stop else len(log)
    for line in TEST_STATUS.finditer(log):
        test = (line["binary"], line["test"])
        status = ATTEMPT.sub("", line["status"])
        if status in TEST_PASSED:
            passed.add(test)
        elif cut_short and (line.start() > stopped or status.startswith("SIG")):
            continue
        elif TEST_FAILED.fullmatch(status):
            failed.add(test)
    return passed, failed


def have_results(path: Path, tests: set[Test]) -> bool:
    """Whether each of `tests` has passed or failed in the output of a nextest run so far."""
    if not tests:
        return False
    whole_lines, _, _ = path.read_text(errors="replace").rpartition("\n")
    passed, failed = test_results(whole_lines, cut_short=True)
    return tests <= passed | failed


def mutant_name(outcome: dict) -> str | None:
    scenario = outcome.get("scenario")
    return scenario["Mutant"]["name"] if isinstance(scenario, dict) else None


def read_outcomes(path: Path) -> list[dict]:
    return json.loads(path.read_text()).get("outcomes", []) if path.is_file() else []


def last_phase(outcome: dict) -> dict:
    return (outcome.get("phase_results") or [{}])[-1]


def build_failed(outcome: dict) -> bool:
    """Whether the build failed, before the tests or as they started."""
    if outcome.get("summary") == UNVIABLE:
        return True
    return last_phase(outcome).get("process_status") == {"Failure": NEXTEST_BUILD_FAILED}


def caught_mutants(path: Path) -> dict[str, Caught]:
    """The caught mutants of an outcomes.json by name, with what their logs say."""
    found = {}
    for outcome in read_outcomes(path):
        if outcome.get("summary") != CAUGHT:
            continue
        tests = outcome["phase_results"][-1]
        log = (path.parent / outcome["log_path"]).read_text(errors="replace")
        found[mutant_name(outcome)] = Caught(
            tests["argv"],
            test_results(log)[1],
            build_failed(outcome),
            sum(phase.get("duration", 0) for phase in outcome["phase_results"]),
        )
    return found


def baseline_ran_no_test(path: Path) -> bool:
    """Whether cargo-mutants accepted an unmutated run in which no test passed.

    nextest fails a run without tests, unless its settings say `no-tests = "pass"`.
    """
    for outcome in read_outcomes(path):
        if outcome.get("scenario") == "Baseline" and outcome.get("summary") == "Success":
            log = (path.parent / outcome["log_path"]).read_text(errors="replace")
            summary = SUMMARY.search(ANSI_STYLE.sub("", log))
            return not test_results(log)[0] and not int(summary and summary["passed"] or 0)
    return False


def without_verdict(path: Path, caught: dict) -> dict:
    """The part of the report `caught` with the caught mutants that `path` no longer holds."""
    kept = {mutant_name(outcome) for outcome in read_outcomes(path)}
    return {
        "outcomes": [
            outcome
            for outcome in caught.get("outcomes", [])
            if outcome.get("summary") == CAUGHT and mutant_name(outcome) not in kept
        ]
    }


def drop_outcomes(path: Path, names: Iterable[str]) -> None:
    dropped = set(names)
    if not dropped:
        return
    report = json.loads(path.read_text())
    kept = [outcome for outcome in report["outcomes"] if mutant_name(outcome) not in dropped]
    path.write_text(json.dumps({**report, "outcomes": kept}, indent=2) + "\n")


def drop_unproven(path: Path) -> set[str]:
    """Drop every verdict that needs a run without the mutant, for a check that did not end.

    Returns the mutants that such a run could have confirmed.
    """
    if baseline_ran_no_test(path):
        path.write_text(json.dumps({"outcomes": []}) + "\n")
        return set()
    drop_starved_builds(path)
    drop_meaningless_exits(path)
    unproven = {*caught_mutants(path), *unproven_builds(path)}
    drop_outcomes(path, unproven)
    return unproven


def report_failed_baseline(path: Path) -> bool:
    """Whether cargo-mutants ran the unmutated code and stopped because it failed."""
    for outcome in read_outcomes(path):
        if outcome.get("scenario") == "Baseline" and outcome.get("summary") != "Success":
            tested = last_phase(outcome).get("phase") == "Test"
            cause = "fails its tests" if tested else "does not build"
            print(
                f"mutants: the unmutated code {cause}, so no mutant was tested; the run fails. "
                f"Log: {path.parent / outcome['log_path']}"
            )
            return True
    return False


def drop_meaningless_exits(path: Path) -> bool:
    """Drop the mutants whose build or tests ended in a way that says nothing about them."""
    found: dict[str, list[dict]] = {}
    for outcome in read_outcomes(path):
        meaningful = MEANINGFUL_EXITS.get(outcome.get("summary"))
        if mutant_name(outcome) is None or meaningful is None:
            continue
        status = last_phase(outcome).get("process_status")
        code = status.get("Failure") if isinstance(status, dict) else None
        if code not in meaningful:
            cause = f" because {EXIT_CAUSES[code]}" if code in EXIT_CAUSES else ""
            ended = "ended by a signal" if code is None else f"exited {code}{cause}"
            found.setdefault(ended, []).append(outcome)
    for ended, outcomes in found.items():
        log = path.parent / outcomes[0]["log_path"]
        print("\n".join(log.read_text(errors="replace").splitlines()[-SHOWN_LOG_LINES:]))
        print(
            f"mutants: {len(outcomes)} mutants get no verdict, their build or test run {ended}, "
            f"which says nothing about them; the run fails. Log of the first, "
            f"{mutant_name(outcomes[0])}: {log}"
        )
    drop_outcomes(path, [mutant_name(outcome) for part in found.values() for outcome in part])
    return bool(found)


def unproven_builds(path: Path) -> dict[str, list[str]]:
    """The mutants that did not build after the last build that worked, with their build commands.

    A mutant that built later shows that the unmutated code still did. After these nothing does.
    """
    found: dict[str, list[str]] = {}
    for outcome in read_outcomes(path):
        if outcome.get("summary") == UNVIABLE:
            found[mutant_name(outcome)] = last_phase(outcome)["argv"]
        elif not build_failed(outcome):
            found.clear()
    return found


def confirm_builds(path: Path, run_tests: RunTests) -> int | None:
    """Build the unmutated code when nothing else shows that it builds, or drop the verdicts.

    Returns the results of `confirm_caught`.
    """
    unproven = unproven_builds(path)
    if not unproven:
        return 0
    print(f"mutants: {len(unproven)} mutants did not build; building the code without a mutant")
    for command in dict.fromkeys(map(tuple, unproven.values())):
        status, output = run_tests(list(command), set())
        if status == 0:
            continue
        drop_outcomes(path, unproven)
        if status is None:
            print("mutants: no time left to build the unmutated code, so they get no verdict")
            return None
        print(output, file=sys.stderr)
        print(
            f"mutants: the unmutated code does not build, exit {status}, so they get no verdict; "
            f"the run fails. Log: {path.parent.with_name(UNMUTATED_LOG)}"
        )
        return BASELINE_FAILED
    return 0


def drop_starved_builds(path: Path) -> dict[str, str]:
    """Drop the mutants whose build ran out of disk space or memory, and name what was missing."""
    found = {}
    for outcome in read_outcomes(path):
        name = mutant_name(outcome)
        if name is None or not build_failed(outcome):
            continue
        log = ANSI_STYLE.sub("", (path.parent / outcome["log_path"]).read_text(errors="replace"))
        if DISK_FULL in log:
            found[name] = "the disk was full when it was built"
        elif OUT_OF_MEMORY.search(log):
            found[name] = "its build ran out of memory"
    drop_outcomes(path, found)
    return found


def without_options(command: list[str], valued: set[str], flags: set[str]) -> list[str]:
    """The command without these options and their values, up to its first `--`."""
    kept = []
    skips_value = False
    for part in command:
        if skips_value:
            skips_value = False
        elif part in valued:
            skips_value = True
        elif part not in flags and part.partition("=")[0] not in valued:
            kept.append(part)
    return kept


def unmutated_command(command: list[str], failed: set[Test] | None, runs: int = 1) -> list[str]:
    """The test command of a mutant for the code without it.

    It runs the `failed` tests alone, `runs` times, or without them every test of the command once.
    """
    end = command.index("--") if "--" in command else len(command)
    valued = REPORT_OPTIONS if failed is None else REPORT_OPTIONS | FILTER_OPTIONS
    own = without_options(command[:end], valued, FAIL_FAST_FLAGS)
    selection = []
    if failed is not None:
        expressions = [
            f"binary_id(={binary}) & test(={test})" for binary, test in sorted(failed)
        ] or ["none()"]
        selection = [part for expression in expressions for part in ("-E", expression)]
        selection += ["--stress-count", str(runs)]
    report = ["--no-fail-fast", "--no-tests=pass", "--retries=0", "--status-level=pass"]
    return [*own, *selection, *report, *command[end:]]


@dataclass
class Unmutated:
    """What the runs without a mutant showed about the tests of one command."""

    run_tests: RunTests
    failed: set[Test] = field(default_factory=set)
    reliable: set[Test] = field(default_factory=set)
    built: bool = False
    cut_short: bool = False
    red: bool = False

    def run(
        self, command: list[str], until: Iterable[Test] = ()
    ) -> tuple[int | None, set[Test], str]:
        """One run, stopped once each test in `until` has a result.

        Returns its exit status, None when it was stopped, the tests that passed, and its output.
        """
        status, output = self.run_tests(command, set(until))
        log = ANSI_STYLE.sub("", output)
        passed, failed = test_results(log, cut_short=status is None)
        if status or failed:
            self.red = True
            self.failed |= failed
            print(log, file=sys.stderr)
            ended = "were cut short" if status is None else f"exited {status}"
            print(f"mutants: the unmutated tests failed and {ended}; the run fails")
        return status, passed - failed, log

    def check(
        self,
        command: list[str],
        tests: set[Test],
        seconds: float,
        seconds_left: Callable[[], float],
    ) -> None:
        """Run `tests` alone several times, once next to all others, then alone while it is cheap.

        Next to the others each test also meets what those do at the same time. That run starts all
        of them in the usual order, and ends once each of `tests` has a result. Out of time, the
        tests that had passed there by then count.
        """
        status, alone, log = self.run(unmutated_command(command, tests, UNMUTATED_RUNS))
        self.built = status in (0, NEXTEST_TEST_RUN_FAILED)
        self.cut_short = status is None
        wanted = tests & alone
        if not wanted or not self.built:
            return
        status, together, _ = self.run(unmutated_command(command, None), wanted)
        self.cut_short = status is None and not wanted <= together | self.failed
        self.reliable = wanted & together
        spare = min(seconds * REPEAT_SHARE, REPEAT_SECONDS, seconds_left())
        if not self.red and not self.cut_short and (runs := further_runs(log, spare)):
            self.run(unmutated_command(command, tests, runs))
        self.reliable -= self.failed


def further_runs(log: str, seconds: float) -> int:
    """How many runs fit into `seconds`, from the time UNMUTATED_RUNS of them took."""
    summary = SUMMARY.search(log)
    if summary is None or seconds <= 0:
        return 0
    each = float(summary["seconds"]) / UNMUTATED_RUNS
    return MOST_UNMUTATED_RUNS if each == 0 else min(MOST_UNMUTATED_RUNS, int(seconds / each))


def confirm_caught(
    path: Path, run_tests: RunTests, seconds_left: Callable[[], float] = lambda: math.inf
) -> int | None:
    """Drop the verdict of each caught mutant whose failed tests also fail without it.

    Without a test in the baseline, no mutant keeps a verdict, and without disk space or memory no
    failed build is one. Neither is an exit code that names a fault around the mutant, nor a failed
    build when the unmutated code does not build. Returns 0 when the unmutated code passes,
    BASELINE_FAILED when it does not or a mutant lost its verdict, and None when the time ran out
    for one.
    """
    if report_failed_baseline(path):
        return BASELINE_FAILED
    if baseline_ran_no_test(path):
        path.write_text(json.dumps({"outcomes": []}) + "\n")
        print("mutants: the unmutated run ran no test, so no mutant has a verdict; the run fails")
        return BASELINE_FAILED
    unbuilt = drop_starved_builds(path)
    for name, cause in unbuilt.items():
        print(f"no verdict, {cause}: {name}")
    meaningless = drop_meaningless_exits(path)
    by_command: dict[tuple[str, ...], dict[str, Caught]] = {}
    for name, verdict in caught_mutants(path).items():
        by_command.setdefault(tuple(verdict.command), {})[name] = verdict
    results = [
        confirm_command(path, list(command), caught, run_tests, seconds_left)
        for command, caught in by_command.items()
    ]
    results.append(confirm_builds(path, run_tests))
    if unbuilt or meaningless or BASELINE_FAILED in results:
        return BASELINE_FAILED
    return None if None in results else 0


def confirm_command(
    path: Path,
    command: list[str],
    caught: dict[str, Caught],
    run_tests: RunTests,
    seconds_left: Callable[[], float],
) -> int | None:
    """Confirm the mutants that one test command caught; the results of `confirm_caught`."""
    print(f"mutants: running the tests that failed for {len(caught)} mutants without a mutant")
    tests = {test for verdict in caught.values() for test in verdict.failed}
    seconds = sum(verdict.seconds for verdict in caught.values())
    unmutated = Unmutated(run_tests)
    unmutated.check(command, tests, seconds, seconds_left)
    unproven = [
        name
        for name, verdict in caught.items()
        if not verdict.failed & unmutated.reliable
        and not (verdict.build_failed and unmutated.built)
    ]
    drop_outcomes(path, unproven)
    for binary, test in sorted(unmutated.failed):
        print(f"fails without a mutant too: {binary} {test}")
    if unmutated.cut_short:
        print("mutants: no time left to run the failed tests without a mutant")
    for name in unproven:
        print(f"no verdict, no failed test is known to pass without the mutant: {name}")
    if unmutated.red or (unproven and not unmutated.cut_short):
        return BASELINE_FAILED
    return None if unproven else 0
