"""The old-binary step runs the last release's store tests with the migrations written since."""

from __future__ import annotations

import subprocess
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from signal_sandbox import Sandbox, program

FAKE_GIT = """#!/bin/sh
case "$1 ${2:-}" in
  "describe "*) echo v1.0.0 ;;
  "worktree add") cp -r release "$4" ;;
  "worktree remove") rm -rf "$4" ;;
esac
"""
FAKE_CARGO = """#!/bin/sh
case $1 in
  metadata)
    echo '{"packages": [
      {"name": "baukit-jobs", "features": {"egress": [], "trace-validation": []}},
      {"name": "baukit-other", "features": {"extra": []}}
    ]}' ;;
  test)
    shift
    echo "server=$BAUKIT_TEST_POSTGRES_SERVER_URL" >> "$FAKE_STATE/cargo"
    echo "$*" | sed 's|--manifest-path [^ ]*/||' >> "$FAKE_STATE/cargo"
    cat "${2%/*}/crates/baukit-jobs/migrations/0001_a.sql" >> "$FAKE_STATE/cargo"
    exit "${FAKE_TEST_STATUS:-0}" ;;
esac
"""
MANIFEST = """postgres_image = "postgres"
[[crate]]
name = "baukit-jobs"
[[crate]]
name = "baukit-sync"
[shipped]
files = []
[old_binary]
tests = [{tests}]
"""
MIGRATIONS = Path("rust/crates/baukit-jobs/migrations")
SYNC_MIGRATIONS = Path("rust/crates/baukit-sync/migrations")
HELPERS = (
    "migrations-old-binary.sh",
    "nextest-postgres.sh",
    "rust-test-features.py",
    "check-migrations.py",
    "process_runner.py",
    "release_diff.py",
    "step_count.py",
    "stop_signals.py",
)


class OldBinaryTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.sandbox = Sandbox(Path(directory.name))
        self.sandbox.copy(*(f"scripts/{name}" for name in HELPERS))
        self.sandbox.fake("git", FAKE_GIT)
        self.sandbox.fake("cargo", FAKE_CARGO)
        self.counts = Path(directory.name, "counts")
        for root in (self.sandbox.root, self.sandbox.root / "release"):
            program(root / MIGRATIONS / "0001_a.sql", "SELECT 1;\n")
            program(root / SYNC_MIGRATIONS / "0001_a.sql", "SELECT 9;\n")
            program(root / "rust/migrations.toml", MANIFEST.replace("{tests}", ""))

    def run_step(self, tests: str, **environment: str) -> subprocess.CompletedProcess[str]:
        program(self.sandbox.root / "rust/migrations.toml", MANIFEST.replace("{tests}", tests))
        return run_process(
            ["sh", "scripts/migrations-old-binary.sh"],
            cwd=self.sandbox.root,
            env={
                **self.sandbox.environment,
                "STOP_AT": "",
                "STOP_SIGNAL": "TERM",
                "BAUKIT_GATE_COUNTS": str(self.counts),
                **environment,
            },
            capture_output=True,
            text=True,
        )

    def cargo(self) -> str:
        log = self.sandbox.state / "cargo"
        return log.read_text() if log.exists() else ""

    def add_migration(self) -> None:
        program(self.sandbox.root / MIGRATIONS / "0002_b.sql", "SELECT 2;\n")

    def test_an_empty_list_fails(self) -> None:
        self.add_migration()
        result = self.run_step("")
        self.assertEqual(result.returncode, 1)
        self.assertIn("lists no [old_binary] tests", result.stderr)
        self.assertEqual(self.cargo(), "")

    def test_the_tests_of_the_release_run_with_the_new_migration(self) -> None:
        self.add_migration()
        result = self.run_step('"baukit-jobs:integration", "baukit-sync:store"')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            [line for line in self.cargo().splitlines() if line.strip(";")],
            [
                "server=postgres://postgres:postgres@127.0.0.1:1/postgres",
                "Cargo.toml --no-fail-fast --package baukit-jobs --package baukit-sync "
                "--test integration --test store --features baukit-jobs/egress -- --ignored",
                "SELECT 1;",
                "SELECT 2;",
            ],
        )
        self.assertEqual(self.counts.read_text(), "checked 2 old-binary test targets\n")
        self.assertEqual(self.sandbox.left(), [])

    def test_a_failing_test_of_the_release_fails_the_step(self) -> None:
        self.add_migration()
        result = self.run_step('"baukit-jobs:integration"', FAKE_TEST_STATUS="101")
        self.assertEqual(result.returncode, 101)
        self.assertEqual(self.sandbox.left(), [])

    def test_without_a_new_migration_nothing_runs(self) -> None:
        result = self.run_step('"baukit-jobs:integration"')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.cargo(), "")
        self.assertEqual(
            self.counts.read_text(), "skipped 1 old-binary check, no migration since v1.0.0\n"
        )


if __name__ == "__main__":
    unittest.main()
