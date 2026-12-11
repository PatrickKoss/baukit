from __future__ import annotations

import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from test_verification_scripts import load

mutants = load("mutants")


class LineRangesTest(unittest.TestCase):
    def test_reads_the_added_ranges_and_skips_pure_deletions(self) -> None:
        diff = "@@ -3 +3 @@\n-a\n+b\n@@ -10,2 +9,0 @@\n-c\n-d\n@@ -20,0 +20,4 @@\n+e\n"
        self.assertEqual(mutants.line_ranges(diff), [(3, 3), (20, 23)])


class RustDiffBudgetTest(unittest.TestCase):
    """The rust-diff step runs only when the estimate from the last full run fits the budget."""

    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.ran: list[str] = []
        patches = [
            mock.patch.object(mutants, "ROOT", self.root),
            mock.patch.object(mutants, "rust_diff_file", lambda workspace, *_: Path(workspace)),
            mock.patch.object(
                mutants, "listed_mutants", lambda workspace, _: self.counts[workspace]
            ),
            mock.patch.object(mutants, "run_cargo_mutants", self.fake_run),
            mock.patch.object(mutants, "survivors", lambda _: 0),
        ]
        for patch in patches:
            patch.start()
            self.addCleanup(patch.stop)
        self.counts = {"rust": 10, "cli": 0}

    def fake_run(self, workspace: str, *_: object) -> int:
        self.ran.append(workspace)
        return 0

    def store(self, seconds_per_mutant: float) -> None:
        state = self.root / mutants.STATE
        state.mkdir(parents=True)
        timing = {"rust": {"seconds_per_mutant": seconds_per_mutant}}
        (state / mutants.TIMING).write_text(json.dumps(timing))

    def run_step(self, *arguments: str) -> tuple[int, str]:
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = mutants.main(["rust-diff", "--base", "base", *arguments])
        return status, output.getvalue()

    def test_defers_without_timing(self) -> None:
        status, output = self.run_step()
        self.assertEqual(status, 0)
        self.assertIn("no timing from a full run yet; deferred to nightly", output)
        self.assertIn("make mutants-diff", output)
        self.assertEqual(self.ran, [])

    def test_defers_an_estimate_over_the_budget(self) -> None:
        self.store(7.0)
        status, output = self.run_step()
        self.assertEqual(status, 0)
        self.assertIn("estimate 70 s for 10 mutants is over 60 s; deferred to nightly", output)
        self.assertEqual(self.ran, [])

    def test_runs_the_workspaces_with_mutants_when_the_estimate_fits(self) -> None:
        self.store(6.0)
        status, _ = self.run_step()
        self.assertEqual(status, 0)
        self.assertEqual(self.ran, ["rust"])

    def test_no_budget_runs_without_timing(self) -> None:
        status, _ = self.run_step("--no-budget")
        self.assertEqual(status, 0)
        self.assertEqual(self.ran, ["rust"])

    def test_a_diff_without_mutants_runs_nothing(self) -> None:
        self.counts = {"rust": 0, "cli": 0}
        status, output = self.run_step()
        self.assertEqual(status, 0)
        self.assertNotIn("deferred", output)
        self.assertEqual(self.ran, [])


class TimingTest(unittest.TestCase):
    def test_averages_the_phase_time_of_mutants_and_skips_the_baseline(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "outcomes.json"
            phases = [{"duration": 1.5}, {"duration": 2.5}]
            outcomes = [
                {"scenario": "Baseline", "phase_results": [{"duration": 100}]},
                {"scenario": {"Mutant": {}}, "phase_results": phases},
                {"scenario": {"Mutant": {}}, "phase_results": [{"duration": 2}]},
            ]
            path.write_text(json.dumps({"outcomes": outcomes}))
            self.assertEqual(mutants.seconds_per_mutant([path]), (3.0, 2))


if __name__ == "__main__":
    unittest.main()
