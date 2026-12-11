import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from test_rust_tests import pinned_nextest

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "cli-tests.sh"

FAKE_CARGO = """#!/bin/sh
case "$1 $2" in
  "nextest --version") echo "cargo-nextest ${FAKE_NEXTEST_VERSION} (abc 2026-01-01)" ;;
  "nextest run")
    echo "nextest $*" >> "$FAKE_LOG"
    references=$INSTA_SNAPSHOT_REFERENCES_FILE
    [ -z "${FAKE_SNAPSHOT_REFERENCE:-}" ] || echo "$FAKE_SNAPSHOT_REFERENCE" >> "$references"
    mkdir -p "$FAKE_TARGET/nextest/gate"
    echo "<testsuites/>" > "$FAKE_TARGET/nextest/gate/junit.xml"
    exit "${FAKE_NEXTEST_STATUS:-0}" ;;
  "metadata --manifest-path") echo "{\\"target_directory\\": \\"$FAKE_TARGET\\"}" ;;
  "test --manifest-path") echo "doctests $*" >> "$FAKE_LOG" ;;
esac
"""


class CliTestsScriptTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        scratch = Path(directory.name)
        bin_directory = scratch / "bin"
        bin_directory.mkdir()
        cargo = bin_directory / "cargo"
        cargo.write_text(FAKE_CARGO, encoding="utf-8")
        cargo.chmod(0o755)
        self.log = scratch / "log"
        self.reports = scratch / "reports"
        self.reports.mkdir()
        self.snapshots = scratch / "cli" / "tests" / "snapshots" / "output"
        self.snapshots.mkdir(parents=True)
        self.environment = {
            **os.environ,
            "PATH": f"{bin_directory}:{os.environ['PATH']}",
            "FAKE_LOG": str(self.log),
            "FAKE_TARGET": str(scratch / "target"),
            "FAKE_NEXTEST_VERSION": pinned_nextest(),
            "BAUKIT_GATE_TEST_REPORT_DIR": str(self.reports),
            "BAUKIT_INSTA_SNAPSHOT_ROOT": str(scratch / "cli"),
        }

    def run_script(self, **extra: str) -> subprocess.CompletedProcess:
        return run_process(
            ["sh", str(SCRIPT), "--test-threads", "3"],
            env={**self.environment, **extra},
            capture_output=True,
            text=True,
        )

    def logged(self) -> list[str]:
        return self.log.read_text(encoding="utf-8").splitlines()

    def test_runs_every_test_and_the_doctests_and_writes_the_report(self):
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        nextest, doctests = self.logged()
        self.assertIn("--run-ignored all --test-threads 3", nextest)
        self.assertIn("--profile gate", nextest)
        self.assertTrue(doctests.startswith("doctests test --manifest-path cli/Cargo.toml --doc"))
        self.assertTrue((self.reports / "cli-tests.xml").is_file())

    def test_a_failing_run_still_writes_the_report_and_fails(self):
        result = self.run_script(FAKE_NEXTEST_STATUS="3")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue((self.reports / "cli-tests.xml").is_file())
        self.assertTrue(self.logged()[-1].startswith("doctests "))

    def test_a_stray_snapshot_fails_only_when_the_caller_asks(self):
        stray = self.snapshots / "check_output__stray.snap"
        stray.write_text("value\n", encoding="utf-8")
        self.assertEqual(self.run_script().returncode, 0)
        result = self.run_script(BAUKIT_INSTA_UNREFERENCED="reject")
        self.assertEqual(result.returncode, 1)
        self.assertIn(str(stray.resolve()), result.stderr)
        read = self.run_script(
            BAUKIT_INSTA_UNREFERENCED="reject", FAKE_SNAPSHOT_REFERENCE=str(stray)
        )
        self.assertEqual(read.returncode, 0, read.stderr)

    def test_refuses_a_nextest_other_than_the_pin(self):
        result = self.run_script(FAKE_NEXTEST_VERSION="0.0.1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("needs cargo-nextest", result.stderr)


if __name__ == "__main__":
    unittest.main()
