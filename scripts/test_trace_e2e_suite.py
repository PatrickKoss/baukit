import contextlib
import io
import os
import re
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import trace_e2e_suite as suite

SCRIPT = (Path(__file__).resolve().parent / "trace-e2e.sh").read_text()


class FakeTraceE2e:
    def __init__(self, statuses: dict[str, int]) -> None:
        self.statuses = statuses
        self.calls: list[tuple[list[str], dict[str, str]]] = []

    def __call__(self, command: list[str], log: Path, env: dict[str, str]) -> int:
        arguments = command[2:]
        self.calls.append((arguments, env))
        status = self.statuses.get(log.stem, 0)
        log.write_text(f"output\nresult={log.stem} ended with {status}\n")
        return status


class TraceE2eSuiteTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.counts = self.root / "counts"

    def run_suite(self, runner: FakeTraceE2e, *arguments: str) -> tuple[int, str]:
        output = io.StringIO()
        env = {"BAUKIT_GATE_COUNTS": str(self.counts), "BAUKIT_BIN": "/other/baukit"}
        places = ["--work", str(self.root / "work"), "--out", str(self.root / "out")]
        with mock.patch.dict(os.environ, env), contextlib.redirect_stdout(output):
            code = suite.main([*places, *arguments], run=runner)
        return code, output.getvalue()

    def test_every_scenario_and_revert_runs_and_is_counted(self) -> None:
        runner = FakeTraceE2e({})
        code, output = self.run_suite(runner)
        self.assertEqual(code, 0, output)
        reverts = set(re.search(r'^REVERTS="([^"]+)"', SCRIPT, re.M)[1].split())
        scenarios = set(re.search(r'^SCENARIOS="([^"]+)"', SCRIPT, re.M)[1].split())
        runs = [arguments for arguments, _ in runner.calls if arguments[0] == "run"]
        self.assertEqual({revert for run in runs for revert in run[4:]}, reverts)
        # The generated-fixture gate runs fixture-gate in its platform flavors.
        self.assertEqual({run[3] for run in runs}, scenarios - {"fixture-gate"})
        self.assertIn(f"checked {len(reverts)} design reverts", self.counts.read_text())

    def test_lanes_use_their_own_ports_and_the_cli_of_the_checkout(self) -> None:
        runner = FakeTraceE2e({})
        self.run_suite(runner)
        offsets = {env["TRACE_E2E_PORT_OFFSET"] for _, env in runner.calls}
        self.assertEqual(len(offsets), len(suite.LANES))
        self.assertFalse([env for _, env in runner.calls if "BAUKIT_BIN" in env])

    def test_a_failed_run_fails_the_step_and_shows_its_reason(self) -> None:
        code, output = self.run_suite(FakeTraceE2e({"f05-joblease-attempt": 5}))
        self.assertEqual(code, 1)
        self.assertRegex(output, r"f05 +joblease-attempt +rejected +5 .*ended with 5")

    def test_a_product_that_cannot_be_generated_fails_its_whole_lane(self) -> None:
        runner = FakeTraceE2e({"fixture": 2})
        code, output = self.run_suite(runner, "--lane", "web")
        self.assertEqual(code, 1)
        self.assertEqual(len(runner.calls), 1)
        self.assertRegex(output, r"delete-during-sync +erasure-lock-free-guard +rejected +2 ")


if __name__ == "__main__":
    unittest.main()
