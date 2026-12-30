from __future__ import annotations

import os
import re
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/ci-java.sh"
CURL = (
    '#!/bin/sh\nwhile [ $# -gt 1 ]; do\n  [ "$1" = --output ] && cp "$ARCHIVE" "$2"\n  shift\n'
    'done\necho "$1" >"$REQUESTED"\n'
)
ACCEPT_ANY_CHECKSUM = '#!/bin/sh\ncat >"$CHECKED"\n'


class CiJavaTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.program("curl", CURL)
        self.archive("25.0.4.1+1-LTS")

    def program(self, name: str, text: str):
        path = self.bin / name
        path.write_text(text)
        path.chmod(0o755)

    def archive(self, version: str):
        java = self.root / "jdk"
        (java / "bin").mkdir(parents=True, exist_ok=True)
        (java / "bin/java").write_text("")
        (java / "release").write_text(f'JAVA_RUNTIME_VERSION="{version}"\n')
        with tarfile.open(self.root / "jdk.tar.gz", "w:gz") as archive:
            archive.add(java, "jdk")

    def run_script(self, **environment: str) -> subprocess.CompletedProcess[str]:
        return run_process(
            ["bash", str(SCRIPT)],
            env={
                "PATH": f"{self.bin}:{os.environ['PATH']}",
                "GITHUB_ACTIONS": "true",
                "RUNNER_TEMP": str(self.root),
                "GITHUB_ENV": str(self.root / "env"),
                "GITHUB_PATH": str(self.root / "path"),
                "ARCHIVE": str(self.root / "jdk.tar.gz"),
                "REQUESTED": str(self.root / "requested"),
                "CHECKED": str(self.root / "checked"),
                **environment,
            },
            capture_output=True,
            text=True,
            check=False,
        )

    def test_a_file_with_another_checksum_is_refused(self):
        result = self.run_script()

        self.assertNotEqual(result.returncode, 0)
        self.assertIn("FAILED", result.stdout)
        self.assertFalse((self.root / "env").exists())
        self.assertFalse((self.root / "path").exists())

    def test_the_checked_build_becomes_java_home(self):
        self.program("sha256sum", ACCEPT_ANY_CHECKSUM)

        result = self.run_script()

        self.assertEqual(result.returncode, 0, result.stderr)
        home = self.root / "temurin-25.0.4.1+1"
        self.assertTrue((home / "bin/java").is_file())
        self.assertEqual((self.root / "env").read_text(), f"JAVA_HOME={home}\n")
        self.assertEqual((self.root / "path").read_text(), f"{home}/bin\n")
        self.assertRegex((self.root / "checked").read_text(), r"^[0-9a-f]{64}  /")
        self.assertEqual(
            (self.root / "requested").read_text().strip(),
            "https://github.com/adoptium/temurin25-binaries/releases/download/"
            "jdk-25.0.4.1%2B1/OpenJDK25U-jdk_x64_linux_hotspot_25.0.4.1_1.tar.gz",
        )

    def test_an_archive_with_another_version_is_refused(self):
        self.program("sha256sum", ACCEPT_ANY_CHECKSUM)
        self.archive("25.0.5+8-LTS")

        self.assertNotEqual(self.run_script().returncode, 0)
        self.assertFalse((self.root / "env").exists())

    def test_it_runs_only_on_hosted_runners(self):
        self.assertEqual(self.run_script(GITHUB_ACTIONS="").returncode, 2)

    def test_no_workflow_asks_the_adoptium_api(self):
        for directory in (".github/workflows", "templates/common/.github/workflows"):
            for path in sorted((ROOT / directory).glob("*.yml")):
                with self.subTest(workflow=f"{directory}/{path.name}"):
                    self.assertIsNone(re.search(r"actions/setup-java", path.read_text()))


if __name__ == "__main__":
    unittest.main()
