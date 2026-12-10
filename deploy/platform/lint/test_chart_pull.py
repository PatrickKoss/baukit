import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

import helm_yaml

REPO_ROOT = Path(__file__).resolve().parents[3]
LIBRARY = REPO_ROOT / "deploy/lib/chart-pull.sh"
FAKE_HELM = """#!/usr/bin/env bash
count=$(( $(cat "$CALLS" 2>/dev/null || echo 0) + 1 ))
echo "$count" >"$CALLS"
if (( count < SUCCEED_ON )); then
  echo "Error: failed to do request: 429 Too Many Requests" >&2
  exit 1
fi
echo "Digest: sha256:abc"
"""
ATTEMPTS = 4


class ChartPullTest(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(subprocess.run, ["rm", "-rf", str(self.root)], check=False)
        bin_dir = self.root / "bin"
        bin_dir.mkdir()
        helm = bin_dir / "helm"
        helm.write_text(FAKE_HELM)
        helm.chmod(helm.stat().st_mode | stat.S_IXUSR)
        self.calls = self.root / "calls"
        self.log = self.root / "pull.log"
        self.environment = {
            **os.environ,
            "PATH": f"{bin_dir}:{os.environ['PATH']}",
            "CALLS": str(self.calls),
            "BAUKIT_CHART_PULL_ATTEMPTS": str(ATTEMPTS),
            "BAUKIT_CHART_PULL_BACKOFF_SECONDS": "0",
        }

    def pull(self, succeed_on: int) -> subprocess.CompletedProcess[str]:
        script = f'. "{LIBRARY}" && baukit_pull_chart "$@"'
        arguments = ["oci://example/chart", "1.0.0", str(self.root), str(self.log)]
        return helm_yaml.process_runner.run_process(
            ["bash", "-c", script, "pull", *arguments],
            env={**self.environment, "SUCCEED_ON": str(succeed_on)},
            capture_output=True,
            text=True,
        )

    def test_a_dropped_request_is_retried_until_the_pull_succeeds(self) -> None:
        result = self.pull(succeed_on=3)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.calls.read_text().strip(), "3")
        self.assertIn("Digest: sha256:abc", self.log.read_text())

    def test_the_last_failure_is_printed_after_every_attempt_failed(self) -> None:
        result = self.pull(succeed_on=ATTEMPTS + 1)

        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.calls.read_text().strip(), str(ATTEMPTS))
        self.assertIn("helm: Error: failed to do request: 429 Too Many Requests", result.stderr)


if __name__ == "__main__":
    unittest.main()
