"""A mutant counts as caught only when a test that failed passes without it."""

from __future__ import annotations

import contextlib
import io
import json
import signal
import sys
import tempfile
import time
import unittest
from functools import partial
from pathlib import Path
from unittest import mock

from test_mutants import mutants
from test_mutants_nightly import COMMANDS, KERNEL, kernel_mutant
from test_mutants_postgres import PORT, WAIT_SECONDS, MutationRun, mutant

caught_mutants = sys.modules["caught_mutants"]
STORE = mutant("store")["name"]
API = mutant("api")["name"]
SECOND_RUN = "fails_on_every_second_run"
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
            sorted(self.unmutated_runs(), key=lambda run: run["tests"]),
            [{"tests": [f"catches_{name}"], "url": url} for name in ("api", "store")],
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
        for turn in (1, 2):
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

    def test_reads_a_colored_line_of_a_repeated_run(self) -> None:
        line = (
            "\x1b[31;1m        FAIL\x1b[0m [   0.004s] [\x1b[1m2\x1b[0m/\x1b[1m2\x1b[0m] (1/1) "
            "\x1b[35;1mstore\x1b[0m \x1b[36mroles::\x1b[0m\x1b[34;1mexist\x1b[0m\n"
        )
        self.assertEqual(caught_mutants.test_results(line), (set(), {("store", "roles::exist")}))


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
                    UNMUTATED_GRACE_SECONDS=1,
                    sync_copy=lambda copy: (copy / "rust").mkdir(parents=True),
                    start_process=lambda _, **options: mutants.subprocess.Popen(
                        phase["argv"], **options
                    ),
                ),
                contextlib.redirect_stdout(io.StringIO()),
            ):
                environment = {"PATH": "/usr/bin:/bin"}
                run_tests = partial(mutants.run_without_mutant, run, environment, time.monotonic())
                status = mutants.confirm_caught(outcomes, run_tests)
            self.assertIsNone(status)
            self.assertEqual(json.loads(outcomes.read_text())["outcomes"], [])


if __name__ == "__main__":
    unittest.main()
