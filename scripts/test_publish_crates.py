from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parent.parent
SERVER_ERROR = "the remote server responded with an error (status 500 Internal Server Error)"
REFUSED = "the remote server responded with an error (status 403 Forbidden)"

FAKE_CARGO = r"""#!/usr/bin/env bash
crate_state=$FAKE_REGISTRY
case $1 in
  info) test -e "$crate_state/${2%@*}" ;;
  publish)
    crate=$(basename "$(dirname "${@: -1}")")
    echo "$crate" >>"$crate_state/uploads.log"
    tries=$(grep -cx "$crate" "$crate_state/uploads.log")
    if [ "$crate" = baukit-integrations ] && [ "$tries" -le "$FAKE_FAILURES" ]; then
      [ -z "$FAKE_STORES_ANYWAY" ] || touch "$crate_state/$crate"
      echo "$FAKE_MESSAGE" >&2
      exit 101
    fi
    touch "$crate_state/$crate"
    ;;
esac
"""


class PublishCratesTest(unittest.TestCase):
    def publish(
        self, *, failures: int, message: str = SERVER_ERROR, stores_anyway: bool = False
    ) -> tuple[subprocess.CompletedProcess[str], list[str]]:
        with tempfile.TemporaryDirectory() as directory:
            tools = Path(directory, "bin")
            registry = Path(directory, "registry")
            tools.mkdir()
            registry.mkdir()
            for name, body in {"cargo": FAKE_CARGO, "sleep": "#!/bin/sh\n"}.items():
                tool = tools / name
                tool.write_text(body, encoding="utf-8")
                tool.chmod(0o755)
            env = os.environ | {
                "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}",
                "FAKE_REGISTRY": str(registry),
                "FAKE_FAILURES": str(failures),
                "FAKE_MESSAGE": message,
                "FAKE_STORES_ANYWAY": "yes" if stores_anyway else "",
            }
            env.pop("BAUKIT_VERIFIED_CRATES", None)
            env.pop("TOKEN_DEADLINE", None)
            result = run_process(
                ["bash", str(ROOT / "scripts/publish-crates.sh")],
                cwd=ROOT,
                env=env,
                capture_output=True,
                text=True,
                timeout=120,
                check=False,
            )
            uploads = (registry / "uploads.log").read_text(encoding="utf-8").split()
        return result, uploads

    def test_a_server_error_is_retried_and_the_rest_is_published(self) -> None:
        result, uploads = self.publish(failures=2)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(uploads.count("baukit-integrations"), 3)
        self.assertEqual(uploads[-1], "baukit-sim")

    def test_a_lasting_server_error_ends_the_run(self) -> None:
        result, uploads = self.publish(failures=99)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(uploads.count("baukit-integrations"), 3)
        self.assertNotIn("baukit-suite", uploads)

    def test_a_crate_stored_despite_the_error_is_not_uploaded_again(self) -> None:
        result, uploads = self.publish(failures=1, stores_anyway=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(uploads.count("baukit-integrations"), 1)

    def test_a_refusal_is_not_retried(self) -> None:
        result, uploads = self.publish(failures=1, message=REFUSED)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(uploads.count("baukit-integrations"), 1)


if __name__ == "__main__":
    unittest.main()
