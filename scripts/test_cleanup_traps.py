"""A cleanup command that fails must not keep the temporary files of the scripts that run it."""

from __future__ import annotations

import os
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
THEME_TEST = ROOT / "templates/backend/__auth__/scripts/test-keycloak-theme-patches.sh"
FUZZ = ROOT / "scripts/schemathesis-nightly.sh"
SUITE_FEATURES = ROOT / "scripts/check-suite-features.sh"
COMMAND_FAILED = 7
CLEANUP_FAILED = 9
FAKE_DOCKER = f"""#!/bin/sh
case "$*" in
  *" down "*) exit {CLEANUP_FAILED} ;;
  *" up "* | *" exec "*) exit {COMMAND_FAILED} ;;
esac
"""
FAKE_CARGO = f"""#!/bin/sh
case "$1" in clean) exit {CLEANUP_FAILED} ;; esac
"""


class CleanupTrapTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name) / "repository"
        self.programs = Path(directory.name) / "bin"
        self.temporary = Path(directory.name) / "tmp"
        for path in (self.root / "scripts", self.programs, self.temporary):
            path.mkdir(parents=True)
        self.program(self.programs / "docker", FAKE_DOCKER)
        self.program(self.programs / "cargo", FAKE_CARGO)

    def program(self, path: Path, text: str) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        path.chmod(0o755)

    def run_script(self, shell: str, script: Path):
        copy = shutil.copy(script, self.root / "scripts")
        environment = {
            **os.environ,
            "PATH": f"{self.programs}{os.pathsep}{os.environ['PATH']}",
            "TMPDIR": str(self.temporary),
            "KEYCLOAK_ADMIN_USERNAME": "admin",
            "KEYCLOAK_ADMIN_PASSWORD": "admin",
            "KEYCLOAK_TEST_USERNAME": "test",
            "KEYCLOAK_TEST_PASSWORD": "test",
        }
        run = run_process(
            [shell, str(copy)], cwd=self.root, env=environment, capture_output=True, text=True
        )
        self.assertEqual(list(self.temporary.iterdir()), [], run.stderr)
        return run

    def test_the_keycloak_theme_test_reports_the_first_failure_and_the_stack_it_left(self) -> None:
        run = self.run_script("sh", THEME_TEST)
        self.assertEqual(run.returncode, COMMAND_FAILED, run.stderr)
        self.assertIn("was not removed", run.stderr)

    def test_the_contract_fuzz_run_reports_the_first_failure_and_the_stack_it_left(self) -> None:
        self.program(self.root / "cli/target/debug/baukit", "#!/bin/sh\n")
        run = self.run_script("sh", FUZZ)
        self.assertEqual(run.returncode, COMMAND_FAILED, run.stderr)
        self.assertIn("was not removed", run.stderr)

    def test_the_suite_feature_check_fails_when_only_its_cleanup_fails(self) -> None:
        (self.root / "rust").mkdir()
        shutil.copy(ROOT / "rust/Cargo.lock", self.root / "rust")
        (self.root / "scripts/fixtures").symlink_to(ROOT / "scripts/fixtures")
        shutil.copy(ROOT / "scripts/cargo_target.py", self.root / "scripts")
        run = self.run_script("bash", SUITE_FEATURES)
        self.assertEqual(run.returncode, CLEANUP_FAILED, run.stderr)


if __name__ == "__main__":
    unittest.main()
