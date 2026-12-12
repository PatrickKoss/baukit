from __future__ import annotations

import os
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

SCRIPT = Path(__file__).with_name("schemathesis-nightly.sh")
FUZZING_FAILED = 1
FAKE_DOCKER = f"""#!/bin/sh
echo "$*" >> "$FAKE_DOCKER_CALLS"
case "$*" in *" exec "*) exit {FUZZING_FAILED} ;; esac
"""


class StackCleanupTest(unittest.TestCase):
    def test_a_failed_run_removes_its_stack_and_keeps_the_exit_status(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "repository"
            programs = Path(directory) / "bin"
            calls = Path(directory) / "calls"
            for path, text in (
                (programs / "docker", FAKE_DOCKER),
                (programs / "cargo", "#!/bin/sh\n"),
                (root / "cli" / "target" / "debug" / "baukit", "#!/bin/sh\n"),
            ):
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
                path.chmod(0o755)
            (root / "scripts").mkdir()
            script = shutil.copy(SCRIPT, root / "scripts")
            environment = {
                **os.environ,
                "PATH": f"{programs}{os.pathsep}{os.environ['PATH']}",
                "FAKE_DOCKER_CALLS": str(calls),
                "TMPDIR": directory,
            }
            run = run_process(["sh", str(script)], env=environment, capture_output=True, text=True)
            started, fuzzed, removed = calls.read_text().splitlines()
        stack = started.partition(" up ")[0]
        self.assertEqual(run.returncode, FUZZING_FAILED, run.stderr)
        self.assertTrue(fuzzed.startswith(f"{stack} exec "))
        self.assertEqual(removed, f"{stack} down --volumes --remove-orphans")


if __name__ == "__main__":
    unittest.main()
