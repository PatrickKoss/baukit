"""Verify feature-matrix command selection in scripts/check-suite-features.sh."""

from __future__ import annotations

import os
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "check-suite-features.sh"
FAKE_CARGO = """#!/bin/sh
echo "$*" >>"$FAKE_CARGO_LOG"
"""


class SuiteFeaturesScriptTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name) / "repository"
        self.programs = Path(directory.name) / "bin"
        self.log = Path(directory.name) / "cargo.log"
        self.counts = Path(directory.name) / "counts.txt"
        for path in (self.root / "scripts", self.root / "rust", self.programs):
            path.mkdir(parents=True)
        shutil.copy(SCRIPT, self.root / "scripts" / SCRIPT.name)
        shutil.copy(ROOT / "scripts" / "cargo_target.py", self.root / "scripts")
        (self.root / "scripts" / "fixtures").symlink_to(ROOT / "scripts" / "fixtures")
        shutil.copy(ROOT / "rust" / "Cargo.lock", self.root / "rust" / "Cargo.lock")
        cargo = self.programs / "cargo"
        cargo.write_text(FAKE_CARGO)
        cargo.chmod(0o755)

    def run_check(self) -> list[str]:
        environment = {
            **os.environ,
            "PATH": f"{self.programs}{os.pathsep}{os.environ['PATH']}",
            "FAKE_CARGO_LOG": str(self.log),
            "BAUKIT_GATE_COUNTS": str(self.counts),
        }
        result = run_process(
            ["bash", str(self.root / "scripts" / SCRIPT.name)],
            cwd=self.root,
            env=environment,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        return self.log.read_text().splitlines()

    def test_boundary_sets_run_clippy_and_intermediate_features_run_check(self) -> None:
        calls = self.run_check()
        suite_calls = [line for line in calls if " -p baukit-suite " in line and " --lib " in line]
        self.assertEqual(
            suite_calls,
            [
                "clippy --manifest-path rust/Cargo.toml -p baukit-suite --lib"
                " --no-default-features -- -D warnings",
                "check --manifest-path rust/Cargo.toml -p baukit-suite --lib"
                " --no-default-features --features postgres",
                "check --manifest-path rust/Cargo.toml -p baukit-suite --lib"
                " --no-default-features --features runtime",
                "check --manifest-path rust/Cargo.toml -p baukit-suite --lib"
                " --no-default-features --features delivery",
                "check --manifest-path rust/Cargo.toml -p baukit-suite --lib"
                " --no-default-features --features http",
                "check --manifest-path rust/Cargo.toml -p baukit-suite --lib"
                " --no-default-features --features jobs",
                "check --manifest-path rust/Cargo.toml -p baukit-suite --lib"
                " --no-default-features --features platform",
                "check --manifest-path rust/Cargo.toml -p baukit-suite --lib"
                " --no-default-features --features member-copy",
                "clippy --manifest-path rust/Cargo.toml -p baukit-suite --lib"
                " --no-default-features --all-features -- -D warnings",
            ],
        )
        self.assertIn(
            "clippy --manifest-path rust/Cargo.toml -p baukit-test --features suite --lib"
            " -- -D warnings",
            calls,
        )
        self.assertEqual(self.counts.read_text().strip(), "checked 9 feature sets")


if __name__ == "__main__":
    unittest.main()
