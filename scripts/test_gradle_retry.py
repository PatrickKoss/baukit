import os
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

SCRIPT = Path(__file__).resolve().parent / "gradle-retry.sh"
FAKE_GRADLEW = """#!/bin/sh
echo run >> "$CALLS"
if [ "$(wc -l < "$CALLS")" -le "$FAILURES" ]; then
  echo "$FAILURE_TEXT"
  exit 1
fi
echo BUILD SUCCESSFUL
"""
PLUGIN_FAILURE = "Plugin Repositories (could not resolve plugin artifact 'x.gradle.plugin:1.0.0')"
RATE_LIMITED = "Could not GET 'https://repo.example/x.pom'. Received status code 429 from server"


class GradleRetryTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.gradlew = self.root / "gradlew"
        self.gradlew.write_text(FAKE_GRADLEW)
        self.gradlew.chmod(0o755)
        self.log = self.root / "assemble.log"

    def assemble(self, failures: int, text: str) -> tuple[int, int]:
        environment = {
            **os.environ,
            "CALLS": str(self.root / "calls"),
            "FAILURES": str(failures),
            "FAILURE_TEXT": text,
            "GRADLE_RETRY_DELAY_SECONDS": "0",
        }
        result = run_process(
            ["bash", str(SCRIPT), str(self.log), str(self.gradlew)],
            env=environment,
            capture_output=True,
            text=True,
        )
        calls = len((self.root / "calls").read_text().splitlines())
        return result.returncode, calls

    def test_a_failed_plugin_download_is_retried_and_the_log_holds_the_last_run(self) -> None:
        self.assertEqual(self.assemble(1, PLUGIN_FAILURE), (0, 2))
        self.assertIn("BUILD SUCCESSFUL", self.log.read_text())

    def test_a_download_the_repository_refused_is_retried(self) -> None:
        self.assertEqual(self.assemble(1, RATE_LIMITED), (0, 2))

    def test_another_failure_is_not_retried(self) -> None:
        self.assertEqual(self.assemble(1, "Compilation error"), (1, 1))

    def test_the_plugin_download_is_tried_three_times_at_most(self) -> None:
        self.assertEqual(self.assemble(5, PLUGIN_FAILURE), (1, 3))


if __name__ == "__main__":
    unittest.main()
