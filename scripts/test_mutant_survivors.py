from __future__ import annotations

import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path

from test_verification_scripts import load

mutant_survivors = load("mutant-survivors")

MANIFEST = '[package]\nname = "demo"\nedition = "2024"\n'
GUARDED = """
pub fn admit(left: u64, cost: u64) -> bool {
    cost <= left
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P-01: admission.
    /// Guards: demo::admit
    #[test]
    fn admits() {
        assert!(admit(2, 1));
    }
}
"""


def cargo_outcome(file: str, summary: str) -> dict:
    mutant = {
        "name": f"{file}:3:5: replace <= with >",
        "file": file,
        "span": {"start": {"line": 3}},
    }
    return {"scenario": {"Mutant": mutant}, "summary": summary}


def stryker_mutant(status: str) -> dict:
    return {"mutatorName": "EqualityOperator", "status": status, "location": {"start": {"line": 4}}}


class SurvivorPolicyTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        crate = self.root / "rust" / "crates" / "demo"
        (crate / "src").mkdir(parents=True)
        (self.root / "rust" / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/demo"]\n')
        (crate / "Cargo.toml").write_text(MANIFEST)
        (crate / "src" / "lib.rs").write_text(GUARDED)
        (crate / "src" / "other.rs").write_text("pub fn other() {}\n")

    def write(self, name: str, content: dict) -> Path:
        path = self.root / name
        path.write_text(json.dumps(content))
        return path

    def run_policy(self, *arguments: str) -> tuple[int, str]:
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = mutant_survivors.main(["--root", str(self.root), *arguments])
        return status, output.getvalue()

    def cargo(self, *outcomes: dict) -> str:
        return f"rust={self.write('outcomes.json', {'outcomes': list(outcomes)})}"

    def test_a_survivor_in_a_proof_guarded_file_fails(self) -> None:
        status, output = self.run_policy(
            "--cargo", self.cargo(cargo_outcome("crates/demo/src/lib.rs", "MissedMutant"))
        )
        self.assertEqual(status, 1)
        self.assertIn("BLOCKS rust/crates/demo/src/lib.rs:3", output)

    def test_a_survivor_elsewhere_is_listed_and_passes(self) -> None:
        status, output = self.run_policy(
            "--cargo", self.cargo(cargo_outcome("crates/demo/src/other.rs", "MissedMutant"))
        )
        self.assertEqual(status, 0)
        self.assertIn("survived rust/crates/demo/src/other.rs:3", output)

    def test_a_timeout_is_listed_as_a_timeout_and_passes(self) -> None:
        status, output = self.run_policy(
            "--cargo",
            self.cargo(
                {"scenario": "Baseline", "summary": "Success"},
                cargo_outcome("crates/demo/src/lib.rs", "Timeout"),
                cargo_outcome("crates/demo/src/lib.rs", "CaughtMutant"),
            ),
        )
        self.assertEqual(status, 0)
        self.assertIn("timeout rust/crates/demo/src/lib.rs:3", output)
        self.assertIn("0 survived, 0 in proof or kernel files, 1 timed out", output)

    def test_stryker_survivors_under_kernels_fail(self) -> None:
        report = {
            "files": {
                "src/kernels/bucket.ts": {"mutants": [stryker_mutant("NoCoverage")]},
                "src/view.ts": {"mutants": [stryker_mutant("Survived"), stryker_mutant("Timeout")]},
            }
        }
        path = self.write("mutation.json", report)
        status, output = self.run_policy("--stryker", f"typescript/packages/demo={path}")
        self.assertEqual(status, 1)
        self.assertIn("BLOCKS typescript/packages/demo/src/kernels/bucket.ts:4", output)
        self.assertIn("survived typescript/packages/demo/src/view.ts:4", output)
        self.assertIn("timeout typescript/packages/demo/src/view.ts:4", output)
        self.assertIn("2 survived, 1 in proof or kernel files", output)

    def test_a_missing_report_has_no_survivors(self) -> None:
        status, _ = self.run_policy("--cargo", f"rust={self.root / 'absent.json'}")
        self.assertEqual(status, 0)


if __name__ == "__main__":
    unittest.main()
