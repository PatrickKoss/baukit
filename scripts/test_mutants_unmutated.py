"""A mutant counts as caught only when a test that failed passes without it."""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import math
import os
import shutil
import signal
import sys
import tempfile
import time
import unittest
from collections.abc import Iterable
from pathlib import Path
from threading import Event, Timer
from unittest import mock

from process_runner import running_process
from test_mutants import mutants
from test_mutants_nightly import COMMANDS, KERNEL, kernel_mutant
from test_mutants_postgres import PORT, WAIT_SECONDS, MutationRun, mutant

caught_mutants = sys.modules["caught_mutants"]
STORE = mutant("store")["name"]
API = mutant("api")["name"]
UNMUTATED_RUNS = caught_mutants.UNMUTATED_RUNS
SECOND_RUN = "fails_on_every_second_run"
PASSES = "        PASS [   0.010s] (1/2)"
FAILS = "        FAIL [   0.010s] (1/2)"
NEXTEST_LOG = """\
        PASS [   0.004s] (  1/120) store kernels::passes
        FAIL [   1.204s] (  2/120) store::integration roles::exist_already
     SIGABRT [   0.310s] (  3/120) store aborts
 FAIL + LEAK [   0.310s] (  4/120) store fails_and_leaks
     TIMEOUT [  60.310s] (  5/120) store hangs
  stdout ---
            FAIL [   0.010s] (1/1) inner printed_by_a_test
        LEAK [   0.004s] ( 6/120) store leaks
     SIGTERM [   0.004s] ( 7/120) store cut_short_by_the_first_failure
        SLOW [> 60.000s] (  ---/120) store still_runs
"""


def end(pid: int) -> None:
    with contextlib.suppress(ProcessLookupError):
        os.kill(pid, signal.SIGKILL)


class UnmutatedRun(MutationRun):
    def caught_by(self, tests: dict[str, list[str]]) -> None:
        (self.state / "caught-by.json").write_text(json.dumps(tests))

    def fails_without_a_mutant(self, *tests: str) -> None:
        (self.state / "fails-without-a-mutant").write_text(" ".join(tests))

    def unmutated_runs(self) -> list[dict]:
        path = self.state / "unmutated"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def recorded(self) -> str:
        path = self.root / ".ci-gate/mutants/progress.json"
        return " ".join(json.loads(path.read_text())["rust"]["tested"]) if path.exists() else ""


class CaughtTest(UnmutatedRun):
    def test_the_failed_tests_run_again_against_the_server_of_the_mutants(self) -> None:
        status, output = self.step()
        self.assertEqual(status, 0, output)
        url = f"postgres://postgres:postgres@127.0.0.1:{PORT}/postgres"
        self.assertEqual(
            self.unmutated_runs(),
            [
                {"tests": tests, "url": url, "runs": runs}
                for name in ("store", "api")
                for tests, runs in (([f"catches_{name}"], UNMUTATED_RUNS), ("all", 1))
            ],
        )
        self.assertEqual(self.docker_calls().count("run"), 1)

    def test_a_test_that_also_fails_without_the_mutant_fails_every_run(self) -> None:
        self.caught_by({STORE: [SECOND_RUN]})
        self.fails_without_a_mutant(SECOND_RUN)
        for command in (*COMMANDS, ("rust-diff", "--base", "HEAD", "--no-budget")):
            with self.subTest(command=command):
                status, output = self.step(*command)
                self.assertEqual(status, 1, output)
                self.assertIn(f"fails without a mutant too: store {SECOND_RUN}", output)
                self.assertIn(f"pass without the mutant: {STORE}", output)
                self.assertNotIn(f"pass without the mutant: {API}", output)
                self.assertNotIn("shard 1 of 144 is covered", output)
                self.assertNotIn(STORE, self.recorded())

    def test_a_mutant_that_a_reliable_test_catches_too_keeps_its_verdict(self) -> None:
        self.list_mutants(rust=[mutant("store")])
        self.caught_by({STORE: [SECOND_RUN, "reliable"]})
        self.fails_without_a_mutant(SECOND_RUN)
        for turn in range(1, UNMUTATED_RUNS + 1):
            with self.subTest(failing_turn=turn):
                (self.state / "failing-turn").write_text(str(turn))
                (self.root / ".ci-gate/mutants/progress.json").unlink(missing_ok=True)
                status, output = self.step()
                self.assertEqual(status, 1, output)
                self.assertIn(f"fails without a mutant too: store {SECOND_RUN}", output)
                self.assertNotIn("no verdict", output)
                self.assertIn(STORE, self.recorded())

    def test_a_failed_build_catches_only_when_the_unmutated_code_builds(self) -> None:
        self.list_mutants(rust=[mutant("store")])
        self.caught_by({STORE: []})
        (self.state / "unmutated-build-fails").touch()
        status, output = self.step()
        self.assertEqual((status, self.recorded()), (1, ""), output)
        (self.state / "unmutated-build-fails").unlink()
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn(STORE, self.recorded())

    def test_a_test_that_fails_only_next_to_the_others_catches_nothing(self) -> None:
        self.caught_by({STORE: ["needs_quiet"]})
        (self.state / "fails-next-to-others").write_text("needs_quiet")
        status, output = self.step()
        self.assertEqual(status, 1, output)
        self.assertIn("fails without a mutant too: store needs_quiet", output)
        self.assertIn(f"pass without the mutant: {STORE}", output)
        self.assertNotIn(STORE, self.recorded())

    def test_cheap_tests_run_more_often(self) -> None:
        self.list_mutants(rust=[mutant("store", line) for line in range(1, 21)])
        (self.state / "seconds-of-the-runs").write_text("0.5")
        self.caught_by({STORE: ["rare"]})
        self.assertEqual(self.step()[0], 0)
        self.assertEqual([run["runs"] for run in self.unmutated_runs()], [UNMUTATED_RUNS, 1, 20])
        shutil.rmtree(self.root / ".ci-gate")
        self.fails_without_a_mutant("rare")
        (self.state / "failing-turn").write_text(str(UNMUTATED_RUNS + 1))
        status, output = self.step()
        self.assertEqual(status, 1, output)
        self.assertIn(f"pass without the mutant: {STORE}", output)

    def test_a_failure_without_a_readable_test_is_no_verdict_and_fails_the_run(self) -> None:
        self.list_mutants(rust=[mutant("store")])
        self.caught_by({STORE: ["not a test name"]})
        status, output = self.step()
        self.assertEqual((status, self.recorded()), (1, ""), output)
        self.assertNotIn("the unmutated tests failed", output)

    def test_a_build_without_disk_space_is_no_verdict(self) -> None:
        self.list_mutants(rust=[mutant("store")])
        self.caught_by({STORE: []})
        full = "error: No space left on device (os error 28)\n"
        for summary in ("CaughtMutant", "Unviable"):
            with self.subTest(summary=summary):
                (self.state / "untraced.json").write_text(json.dumps({STORE: summary}))
                (self.state / "disk-full").write_text(full)
                status, output = self.step()
                self.assertEqual((status, self.recorded()), (1, ""), output)
                self.assertIn(f"the disk was full when it was built: {STORE}", output)
                (self.state / "disk-full").unlink()
                status, output = self.step()
                self.assertEqual(status, 0, output)
                (self.root / ".ci-gate/mutants/progress.json").unlink()

    def test_mutants_that_do_not_build_need_an_unmutated_build_that_works(self) -> None:
        self.list_mutants(rust=[mutant("store")])
        self.caught_by({STORE: []})
        (self.state / "untraced.json").write_text(json.dumps({STORE: "Unviable"}))
        (self.state / "unmutated-build-fails").touch()
        status, output = self.step()
        self.assertEqual((status, self.recorded()), (1, ""), output)
        self.assertIn("the unmutated code does not build, exit 101", output)
        (self.state / "unmutated-build-fails").unlink()
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn(STORE, self.recorded())

    def test_a_build_that_could_not_start_is_no_verdict(self) -> None:
        (self.state / "untraced.json").write_text(json.dumps({STORE: "Unviable"}))
        (self.state / "exits.json").write_text(json.dumps({STORE: 102}))
        status, output = self.step()
        self.assertEqual((status, self.recorded()), (1, ""), output)
        self.assertIn("1 mutants get no verdict, their build or test run exited 102", output)

    def test_a_verdict_of_an_earlier_format_does_not_count(self) -> None:
        self.list_mutants(rust=[mutant("store")])
        source = (self.root / "rust/src/store.rs").read_bytes()
        earlier = f"{hashlib.sha256(source).hexdigest()} {STORE}"
        for key in (earlier, f"{mutants.VERDICT_FORMAT - 1} {earlier}"):
            stored = json.dumps({"rust": {"tested": [key]}})
            self.write(".ci-gate/mutants/progress.json", stored)
            self.assertIn("tested 1 in", self.step()[1])

    def test_a_stop_during_the_build_of_the_check_ends_the_compilers(self) -> None:
        self.list_mutants(rust=[mutant("store")])
        (self.state / "unmutated-builds").touch()
        compiler = self.state / "compiler"
        self.addCleanup(signal.signal, signal.SIGHUP, signal.signal(signal.SIGHUP, signal.SIG_DFL))
        for stop in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            with self.subTest(stop.name):
                compiler.unlink(missing_ok=True)
                with self.start("rust-diff", "--base", "HEAD") as process:
                    self.wait_for(lambda: compiler.exists() and compiler.read_text())
                    pid = int(compiler.read_text())
                    self.addCleanup(end, pid)
                    process.send_signal(stop)
                    process.communicate(timeout=WAIT_SECONDS)
                self.assertEqual((process.returncode, self.recorded()), (130, ""))
                self.wait_for(lambda pid=pid: not Path(f"/proc/{pid}").exists())
                self.assertEqual(self.servers(), [])

    def test_a_check_that_ignores_the_stop_is_killed(self) -> None:
        self.list_mutants(rust=[mutant("store")])
        (self.state / "unmutated-ignores-the-stop").touch()
        tests = self.state / "ignores-the-stop"
        with self.start("rust-diff", "--base", "HEAD") as process:
            self.wait_for(lambda: tests.exists() and tests.read_text())
            pid = int(tests.read_text())
            self.addCleanup(end, pid)
            process.send_signal(signal.SIGTERM)
            self.wait_for((self.state / "was-stopped").exists)
            (self.state / "budget-end").touch()
            process.communicate(timeout=WAIT_SECONDS)
        self.assertFalse(Path(f"/proc/{pid}").exists())
        self.assertEqual((process.returncode, self.recorded(), self.servers()), (130, "", []))

    def test_nextest_settings_that_hide_a_failure_do_not_hide_what_caught_a_mutant(self) -> None:
        (self.state / "settings-hide-the-tests").touch()
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn(STORE, self.recorded())

    def test_an_interrupted_check_keeps_no_caught_mutant(self) -> None:
        self.list_mutants(rust=[mutant("store")])
        (self.state / "unmutated-hangs").touch()
        with self.start("rust-diff", "--base", "HEAD") as process:
            self.wait_for(self.unmutated_runs)
            process.send_signal(signal.SIGINT)
            process.communicate(timeout=WAIT_SECONDS)
        self.assertEqual((process.returncode, self.recorded()), (130, ""))


class BaselineTest(UnmutatedRun):
    def test_a_baseline_that_ran_no_test_gives_no_verdict_and_covers_no_shard(self) -> None:
        self.write(f"rust/{KERNEL}", "fn f() {}\n")
        self.list_mutants(rust=[kernel_mutant(1)])
        (self.state / "baseline-runs-no-test").touch()
        for summary in ("CaughtMutant", "MissedMutant", "Unviable"):
            for name in ("untraced", "workspace"):
                verdicts = json.dumps({kernel_mutant(1)["name"]: summary})
                (self.state / f"{name}.json").write_text(verdicts)
            for command in COMMANDS:
                with self.subTest(command=command, summary=summary):
                    status, output = self.step(*command)
                    self.assertEqual(status, 1, output)
                    self.assertIn("the unmutated run ran no test", output)
                    self.assertNotIn(" is covered", output)
                    self.assertEqual(self.recorded(), "")


class WorkspaceRetestTest(UnmutatedRun):
    """A guarded mutant that its package misses and the tests of the workspace seem to catch."""

    def setUp(self) -> None:
        super().setUp()
        self.write(f"rust/{KERNEL}", "fn f() {}\n")
        self.missed = kernel_mutant(1)["name"]
        self.list_mutants(rust=[kernel_mutant(1)])
        for run, summary in (("untraced", "MissedMutant"), ("workspace", "CaughtMutant")):
            (self.state / f"{run}.json").write_text(json.dumps({self.missed: summary}))

    def test_a_retest_that_an_unreliable_test_fails_does_not_catch_the_survivor(self) -> None:
        self.caught_by({self.missed: [SECOND_RUN]})
        self.fails_without_a_mutant(SECOND_RUN)
        for command in COMMANDS:
            with self.subTest(command=command):
                status, output = self.step(*command)
                self.assertEqual(status, 1, output)
                self.assertIn(f"pass without the mutant: {self.missed}", output)
                self.assertNotIn("shard 1 of 2 is covered", output)

    def test_a_red_workspace_before_the_first_mutant_fails_the_run(self) -> None:
        (self.state / "fails-None").touch()
        for command in COMMANDS:
            with self.subTest(command=command):
                status, output = self.step(*command)
                self.assertEqual(status, 1, output)
                self.assertIn("cargo mutants for the workspace exited 4", output)
                self.assertNotIn("shard 1 of 2 is covered", output)
                self.assertNotIn(self.missed, self.recorded())


class NextestLogTest(unittest.TestCase):
    def test_reads_failures_but_not_what_a_test_printed(self) -> None:
        passed, failed = caught_mutants.test_results(NEXTEST_LOG)
        self.assertEqual(passed, {("store", "kernels::passes"), ("store", "leaks")})
        self.assertEqual(
            failed,
            {
                ("store::integration", "roles::exist_already"),
                ("store", "aborts"),
                ("store", "fails_and_leaks"),
                ("store", "hangs"),
            },
        )

    def test_a_test_that_the_first_failure_stopped_did_not_fail(self) -> None:
        log = (
            "     SIGKILL [   0.310s] (1/6) store out_of_memory\n"
            "        FAIL [   1.003s] (2/6) store fails\n"
            "  Cancelling due to test failure: immediately terminating 4 tests still running\n"
            "        PASS [   1.004s] (3/6) store ends_in_time\n"
            "     SIGTERM [   1.004s] (4/6) store stopped\n"
            "     SIGKILL [   1.004s] (5/6) store stopped_in_its_signal_handler\n"
            "        FAIL [   1.004s] (6/6) store stopped_without_its_container\n"
            "------------\n"
            "     Summary [   1.005s] 6 tests run: 1 passed, 5 failed, 0 skipped\n"
            "     SIGKILL [   0.310s] (1/6) store out_of_memory\n"
            "        FAIL [   1.003s] (2/6) store fails\n"
            "     SIGKILL [   1.004s] (5/6) store stopped_in_its_signal_handler\n"
        )
        self.assertEqual(
            caught_mutants.test_results(log),
            ({("store", "ends_in_time")}, {("store", "out_of_memory"), ("store", "fails")}),
        )

    def test_a_test_that_ended_by_itself_after_the_first_failure_failed(self) -> None:
        log = (
            f"{FAILS} store first\n"
            "  Cancelling due to test failure: 1 test still running\n"
            f"{FAILS} store second\n"
        )
        self.assertEqual(
            caught_mutants.test_results(log), (set(), {("store", "first"), ("store", "second")})
        )

    def test_reads_a_colored_line_of_a_repeated_run(self) -> None:
        line = (
            "\x1b[31;1m        FAIL\x1b[0m [   0.004s] [\x1b[1m2\x1b[0m/\x1b[1m2\x1b[0m] (1/1) "
            "\x1b[35;1mstore\x1b[0m \x1b[36mroles::\x1b[0m\x1b[34;1mexist\x1b[0m\n"
        )
        self.assertEqual(caught_mutants.test_results(line), (set(), {("store", "roles::exist")}))

    def test_a_retried_test_counts_by_its_last_attempt(self) -> None:
        log = (
            "  TRY 1 FAIL [   0.002s] (───) nx flaky\n"
            "  TRY 1 FAIL [   0.003s] (───) nx bad\n"
            "  TRY 2 PASS [   0.002s] (2/3) nx flaky\n"
            "  TRY 2 FAIL [   0.002s] (3/3) nx bad\n"
            "   FLAKY 2/2 [   0.002s] (2/3) nx flaky\n"
        )
        self.assertEqual(caught_mutants.test_results(log), ({("nx", "flaky")}, {("nx", "bad")}))


class UnmutatedCommandTest(unittest.TestCase):
    REPORT = ("--no-fail-fast", "--no-tests=pass", "--retries=0", "--status-level=pass")

    def test_the_options_of_the_product_do_not_hide_or_repeat_a_result(self) -> None:
        own = ["cargo", "nextest", "run", "--package=app", "--profile", "mutants"]
        command = [*own, "--retries", "2", "--max-fail=1:immediate", "--status-level=fail", "--ff"]
        self.assertEqual(caught_mutants.unmutated_command(command, None), [*own, *self.REPORT])

    def test_the_selection_goes_before_the_arguments_of_the_test_binaries(self) -> None:
        command = ["cargo", "nextest", "run", "-E", "not test(slow)", "--", "--nocapture"]
        self.assertEqual(
            caught_mutants.unmutated_command(command, {("app", "fails")}, 5),
            [
                *command[:3],
                *("-E", "binary_id(=app) & test(=fails)", "--stress-count", "5"),
                *self.REPORT,
                *("--", "--nocapture"),
            ],
        )


class OutcomesTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name) / "outcomes.json"

    def outcomes(self, *entries: tuple[object, str, str, list[str]], seconds: float = 1) -> None:
        found = []
        for number, (scenario, summary, log, command) in enumerate(entries):
            (self.path.parent / f"{number}.log").write_text(log)
            phase = {"argv": command, "process_status": {"Failure": 100}, "duration": seconds}
            found.append(
                {
                    "scenario": scenario,
                    "summary": summary,
                    "log_path": f"{number}.log",
                    "phase_results": [phase],
                }
            )
        self.path.write_text(json.dumps({"outcomes": found}))

    def test_each_mutant_is_checked_with_its_own_command(self) -> None:
        commands = [["nextest", "run", f"--package={name}"] for name in ("store", "api")]
        self.outcomes(
            *(
                ({"Mutant": mutant(name)}, "CaughtMutant", f"{FAILS} {name} t\n", command)
                for name, command in zip(("store", "api"), commands, strict=True)
            )
        )
        ran = []

        def run_tests(command: list[str], _: set[caught_mutants.Test]) -> tuple[int, str]:
            ran.append(command[:3])
            return 0, f"{PASSES} {command[2].partition('=')[2]} t\n"

        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(caught_mutants.confirm_caught(self.path, run_tests), 0)
        self.assertEqual(ran, [command for command in commands for _ in range(2)])
        self.assertEqual(len(caught_mutants.caught_mutants(self.path)), 2)

    def test_the_run_of_every_test_that_is_cut_short_proves_the_tests_that_passed(self) -> None:
        command = ["nextest", "run"]
        self.outcomes(
            ({"Mutant": mutant("store")}, "CaughtMutant", f"{FAILS} store early\n", command),
            ({"Mutant": mutant("api")}, "CaughtMutant", f"{FAILS} api late\n", command),
        )

        def run_tests(command: list[str], _: set[caught_mutants.Test]) -> tuple[int | None, str]:
            if "--stress-count" in command:
                return 0, f"{PASSES} store early\n{PASSES} api late\n"
            return None, f"{PASSES} store early\n{'SIGKILL':>12} [   9.000s] (2/2) api late\n"

        with contextlib.redirect_stdout(io.StringIO()):
            self.assertIsNone(caught_mutants.confirm_caught(self.path, run_tests))
        self.assertEqual(list(caught_mutants.caught_mutants(self.path)), [STORE])

    def confirmed(self, *tests: str, together: tuple[int | None, str]) -> tuple[int | None, int]:
        """The status, and how many of the mutants that one of `tests` each caught stay so."""
        self.outcomes(
            *(
                ({"Mutant": mutant(test)}, "CaughtMutant", f"{FAILS} store {test}\n", ["nextest"])
                for test in tests
            )
        )
        alone = "".join(f"{PASSES} store {test}\n" for test in tests)
        run_tests = mock.Mock(side_effect=[(0, alone), together, (0, alone)])
        with contextlib.redirect_stdout(io.StringIO()):
            status = caught_mutants.confirm_caught(self.path, run_tests)
        self.assertEqual(
            [until for _, until in (run.args for run in run_tests.call_args_list[:2])],
            [set(), {("store", test) for test in tests}],
        )
        return status, len(caught_mutants.caught_mutants(self.path))

    def test_the_run_of_every_test_may_stop_once_the_failed_ones_have_a_result(self) -> None:
        stop = "  Cancelling due to signal: 1 test still running\n"
        passed = f"{PASSES} store a\n{PASSES} store b\n"
        killed = f"{'SIGTERM':>12} [   9.000s] (3/9) store other\n"
        self.assertEqual(
            self.confirmed("a", "b", together=(None, f"{passed}{stop}{killed}")), (0, 2)
        )
        late = f"{PASSES} store a\n{stop}{FAILS} store b\n"
        self.assertEqual(self.confirmed("a", "b", together=(None, late)), (None, 1))

    def test_a_failed_test_that_the_run_of_every_test_never_starts_catches_nothing(self) -> None:
        failed = caught_mutants.BASELINE_FAILED
        for status in (0, 102, -signal.SIGKILL):
            with self.subTest(status=status):
                together = (status, f"{PASSES} store a\n")
                self.assertEqual(self.confirmed("a", "b", together=together), (failed, 1))

    def test_a_test_has_a_result_once_nextest_has_written_its_whole_line(self) -> None:
        log = self.path.with_name("unmutated.log")
        tests = {("store", "a"), ("store", "b")}
        for text, found in (
            ("", False),
            (f"{PASSES} store a\n", False),
            (f"{PASSES} store a\n{PASSES} store b", False),
            (f"{PASSES} store a\n{PASSES} store ba\n", False),
            (f"{PASSES} store a\n        SLOW [> 60.000s] (  ---/2) store b\n", False),
            (f"{PASSES} store a\n{'SIGTERM':>12} [   9.000s] (2/2) store b\n", False),
            (f"{PASSES} store a\n{PASSES} store b\n", True),
            (f"{PASSES} store a\n{FAILS} store b\n", True),
        ):
            with self.subTest(text=text):
                log.write_text(text)
                self.assertIs(caught_mutants.have_results(log, tests), found)
        self.assertFalse(caught_mutants.have_results(log, set()))

    def test_a_test_that_failed_before_the_run_was_cut_short_catches_nothing(self) -> None:
        killed = f"{'SIGKILL':>12} [   9.000s] (2/2) api killed\n"
        cut_short = (None, f"{FAILS} store unstable\n{killed}")
        summary = "     Summary [   0.010s] 2 tests run: 2 passed\n"
        passed = (0, f"{PASSES} store unstable\n{PASSES} api killed\n{summary}")
        for runs, kept in (
            ([cut_short], []),
            ([passed, cut_short], []),
            ([passed, passed, cut_short], [API]),
        ):
            with self.subTest(runs=len(runs)):
                self.outcomes(
                    ({"Mutant": mutant("store")}, "CaughtMutant", f"{FAILS} store unstable\n", []),
                    ({"Mutant": mutant("api")}, "CaughtMutant", f"{FAILS} api killed\n", []),
                )
                run_tests = mock.Mock(side_effect=runs)
                with contextlib.redirect_stdout(io.StringIO()) as output:
                    status = caught_mutants.confirm_caught(self.path, run_tests)
                self.assertEqual(status, caught_mutants.BASELINE_FAILED, output.getvalue())
                self.assertIn("fails without a mutant too: store unstable", output.getvalue())
                self.assertNotIn("too: api killed", output.getvalue())
                self.assertEqual(list(caught_mutants.caught_mutants(self.path)), kept)

    def test_a_test_that_fails_after_the_stop_of_the_run_is_not_blamed(self) -> None:
        for reason in ("signal", "interrupt"):
            stop = f"  Cancelling due to {reason}: 1 test still running\n"
            for early, status in ((PASSES, None), (FAILS, caught_mutants.BASELINE_FAILED)):
                with self.subTest(reason=reason, early=early):
                    self.outcomes(
                        ({"Mutant": mutant("store")}, "CaughtMutant", f"{FAILS} store t\n", [])
                    )
                    log = f"{early} store early\n{stop}{FAILS} store t\n"
                    with contextlib.redirect_stdout(io.StringIO()) as output:
                        found = caught_mutants.confirm_caught(
                            self.path, lambda *_, log=log: (None, log)
                        )
                    self.assertEqual(found, status, output.getvalue())
                    self.assertNotIn("too: store t", output.getvalue())
                    self.assertEqual(caught_mutants.caught_mutants(self.path), {})

    def test_a_run_that_nothing_cut_short_counts_a_failure_after_a_signal(self) -> None:
        log = f"  Cancelling due to signal: 1 test still running\n{FAILS} store t\n"
        self.assertEqual(caught_mutants.test_results(log), (set(), {("store", "t")}))

    def further_runs(self, seconds_of_the_mutant: float, seconds_left: Iterable[float]) -> int:
        """How often a test of 0.1 s runs once more after it passed alone and next to the others."""
        self.outcomes(
            ({"Mutant": mutant("store")}, "CaughtMutant", f"{FAILS} store t\n", ["nextest"]),
            seconds=seconds_of_the_mutant,
        )
        left = iter(seconds_left)
        now = [next(left)]
        runs = []

        def run_tests(command: list[str], _: set[caught_mutants.Test]) -> tuple[int, str]:
            times = command.index("--stress-count") + 1 if "--stress-count" in command else None
            runs.append(int(command[times]) if times else "all")
            now[0] = next(left, now[0])
            return 0, f"{PASSES} store t\n     Summary [   0.500s] 1 test run: 1 passed\n"

        with contextlib.redirect_stdout(io.StringIO()):
            caught_mutants.confirm_caught(self.path, run_tests, lambda: now[0])
        self.assertEqual(runs[:2], [UNMUTATED_RUNS, "all"])
        return sum(runs[2:])

    def test_the_further_runs_fit_into_what_is_left_of_the_budget_after_the_first_ones(
        self,
    ) -> None:
        for left, runs in (((9, 9, 9), 20), ((9, 9, 1), 10), ((9, 1, 0), 0), ((9, 1, -3), 0)):
            with self.subTest(left=left):
                self.assertEqual(self.further_runs(20, left), runs)

    def test_the_further_runs_take_a_minute_at_most(self) -> None:
        with mock.patch.object(caught_mutants, "MOST_UNMUTATED_RUNS", 10_000):
            self.assertEqual(self.further_runs(100_000, [math.inf]), 600)

    def test_a_build_on_a_full_disk_fails_the_run_next_to_other_mutants(self) -> None:
        full = "error: No space left on device (os error 28)\n"
        self.outcomes(
            ({"Mutant": mutant("store")}, "Unviable", full, []),
            ({"Mutant": mutant("api")}, "MissedMutant", "", []),
        )
        with contextlib.redirect_stdout(io.StringIO()):
            status = caught_mutants.confirm_caught(self.path, lambda *_: (0, ""))
        self.assertEqual(status, caught_mutants.BASELINE_FAILED)
        (kept,) = json.loads(self.path.read_text())["outcomes"]
        self.assertEqual(kept["summary"], "MissedMutant")

    def test_a_baseline_without_passing_lines_counts_by_its_summary(self) -> None:
        for passed in (0, 3):
            log = f"     Summary [   0.003s] 3 tests run: {passed} passed, 0 skipped\n"
            self.outcomes(("Baseline", "Success", log, []))
            with self.subTest(passed=passed):
                self.assertEqual(caught_mutants.baseline_ran_no_test(self.path), passed == 0)


class OutOfTimeTest(unittest.TestCase):
    def test_a_check_past_its_grace_period_keeps_no_caught_mutant(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            output = root / "out"
            outcomes = mutants.cargo_outcomes(output)
            outcomes.parent.mkdir(parents=True)
            (outcomes.parent / "1.log").write_text("        FAIL [   0.010s] (1/1) store fails\n")
            phase = {"argv": ["sleep", "60"], "process_status": {"Failure": 100}}
            caught = {
                "scenario": {"Mutant": mutant("store")},
                "summary": "CaughtMutant",
                "log_path": "1.log",
                "phase_results": [phase],
            }
            outcomes.write_text(json.dumps({"outcomes": [caught]}))
            run = mutants.CargoRun("rust", "store", "diff", output, [])
            with (
                mock.patch.multiple(
                    mutants,
                    ROOT=root,
                    sync_copy=lambda copy: (copy / "rust").mkdir(parents=True),
                    running_process=lambda _, *arguments, **options: running_process(
                        phase["argv"], *arguments, **options
                    ),
                ),
                contextlib.redirect_stdout(io.StringIO()),
            ):
                environment = {"PATH": "/usr/bin:/bin"}
                log, ends = run.output / "unmutated.log", time.monotonic() + 1
                without = mutants.RunsWithoutMutant(run, environment, log, ends)
                status = mutants.confirm_caught(outcomes, without.run)
            self.assertIsNone(status)
            self.assertEqual(json.loads(outcomes.read_text())["outcomes"], [])


class StoppedCheckTest(unittest.TestCase):
    """A thread sees no interrupt, only that `stopped` is set."""

    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.stopped = Event()
        root = Path(directory.name)
        self.run_of = mutants.CargoRun("rust", "store", "diff", root, [], stopped=self.stopped)
        copy = mock.patch.multiple(mutants, ROOT=root, sync_copy=lambda _: None)
        copy.start()
        self.addCleanup(copy.stop)
        (self.run_of.copy / "rust").mkdir(parents=True)
        self.started = root / "started"

    def check(self, *arguments: object, first: str = ":") -> int | None:
        script = f"touch {self.started}; {first}; sleep 60"
        ends = time.monotonic() + WAIT_SECONDS
        command = ["sh", "-c", script]
        log = self.run_of.output / "unmutated.log"
        without = mutants.RunsWithoutMutant(self.run_of, dict(os.environ), log, ends)
        return without.run(command, *arguments)[0]

    def test_a_check_does_not_start_after_the_stop(self) -> None:
        self.stopped.set()
        self.assertIsNone(self.check())
        self.assertFalse(self.started.exists())

    def test_a_check_that_runs_ends_with_the_stop(self) -> None:
        begin = time.monotonic()
        Timer(0.5, self.stopped.set).start()
        self.assertIsNone(self.check())
        self.assertTrue(self.started.exists())
        self.assertLess(time.monotonic() - begin, WAIT_SECONDS / 2)

    def test_a_check_ends_with_its_whole_group_once_the_tests_have_a_result(self) -> None:
        child = self.run_of.output / "child"
        begin = time.monotonic()
        status = self.check(
            {("store", "a")}, first=f"echo '{PASSES} store a'; sleep 60 & echo $! > {child}"
        )
        self.assertIsNone(status)
        self.assertLess(time.monotonic() - begin, WAIT_SECONDS / 2)
        with self.assertRaises(ProcessLookupError):
            for _ in range(100):
                os.kill(int(child.read_text()), 0)
                time.sleep(0.05)


if __name__ == "__main__":
    unittest.main()
