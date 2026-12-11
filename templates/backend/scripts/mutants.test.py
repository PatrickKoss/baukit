#!/usr/bin/env python3

import importlib.util
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))
SPEC = importlib.util.spec_from_file_location("mutants", Path(__file__).with_name("mutants.py"))
mutants = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = mutants
SPEC.loader.exec_module(mutants)


def outcome(summary: str, file: str, line: int = 3, seconds: float = 2.0) -> dict:
    return {
        "summary": summary,
        "scenario": {
            "Mutant": {"file": file, "name": f"mutant in {file}", "span": {"start": {"line": line}}}
        },
        "phase_results": [{"duration": seconds}],
    }


class BudgetTest(unittest.TestCase):
    def test_no_timing_defers(self) -> None:
        self.assertEqual(
            mutants.deferral(4, mutants.estimate_seconds(4, {}), 60),
            "no timing from a full run yet",
        )

    def test_estimate_over_budget_defers_and_under_runs(self) -> None:
        timing = {"seconds_per_mutant": 20.0}
        self.assertIn("over 60 s", mutants.deferral(4, mutants.estimate_seconds(4, timing), 60))
        self.assertIsNone(mutants.deferral(3, mutants.estimate_seconds(3, timing), 60))

    def test_seconds_per_mutant_skips_the_baseline(self) -> None:
        outcomes = {
            "outcomes": [
                {"scenario": "Baseline", "phase_results": [{"duration": 100}]},
                outcome("CaughtMutant", "a.rs", seconds=4),
                outcome("MissedMutant", "a.rs", seconds=2),
            ]
        }
        self.assertEqual(mutants.seconds_per_mutant(outcomes), (3.0, 2))


class SurvivorPolicyTest(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)

    def write(self, relative: str, text: str) -> None:
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def test_survivor_in_a_kernel_fails(self) -> None:
        self.write("backend/crates/app-domain/src/kernels/fees.rs", "pub fn fee() {}\n")
        found = mutants.survivors(
            {"outcomes": [outcome("MissedMutant", "crates/app-domain/src/kernels/fees.rs")]}
        )
        self.assertEqual(mutants.report(found, self.root), 1)

    def test_survivor_in_a_file_with_a_kani_proof_fails(self) -> None:
        self.write("backend/crates/app-domain/src/limits.rs", "#[kani::proof]\nfn check() {}\n")
        found = mutants.survivors(
            {"outcomes": [outcome("MissedMutant", "crates/app-domain/src/limits.rs")]}
        )
        self.assertEqual(mutants.report(found, self.root), 1)

    def test_other_survivors_and_timeouts_pass(self) -> None:
        self.write("backend/crates/app-api/src/routes.rs", "pub fn route() {}\n")
        found = mutants.survivors(
            {
                "outcomes": [
                    outcome("MissedMutant", "crates/app-api/src/routes.rs"),
                    outcome("Timeout", "crates/app-domain/src/kernels/fees.rs"),
                ]
            }
        )
        self.assertEqual(
            [survivor.path for survivor in found], ["backend/crates/app-api/src/routes.rs"]
        )
        self.assertEqual(mutants.report(found, self.root), 0)


if __name__ == "__main__":
    unittest.main()
