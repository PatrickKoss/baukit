import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts/ci-apt-sources.sh"


class CiAptSourcesTest(unittest.TestCase):
    def runner_root(self, directory: str, sources: str) -> Path:
        root = Path(directory) / "root"
        (root / "etc/apt/sources.list.d").mkdir(parents=True)
        (root / "etc/apt/sources.list.d/ubuntu.sources").write_text(sources)
        (root / "etc/apt/apt-mirrors.txt").write_text(
            "http://azure.archive.ubuntu.com/ubuntu/\tpriority:1\n"
        )
        (root / "etc/os-release").write_text(
            'NAME="Ubuntu"\nVERSION_ID="26.04"\nVERSION_CODENAME=resolute\n'
        )
        bin_dir = Path(directory) / "bin"
        bin_dir.mkdir()
        sudo = bin_dir / "sudo"
        sudo.write_text('#!/bin/sh\nexec "$@"\n')
        sudo.chmod(0o755)
        return root

    def run_script(self, root: Path, **environment: str) -> subprocess.CompletedProcess[str]:
        path = f"{root.parent / 'bin'}{os.pathsep}{os.environ['PATH']}"
        return run_process(
            ["bash", str(SCRIPT), str(root)],
            env={**os.environ, "PATH": path, "GITHUB_ACTIONS": "true", **environment},
            text=True,
            capture_output=True,
            check=False,
        )

    def test_restores_an_empty_ubuntu_sources_from_the_runner_mirror_list(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = self.runner_root(directory, "")
            result = self.run_script(root)
            self.assertEqual(result.returncode, 0, result.stderr)
            stanzas = (root / "etc/apt/sources.list.d/ubuntu.sources").read_text().split("\n\n")
            self.assertEqual(
                [line for line in stanzas[0].splitlines() if line.startswith(("URIs", "Suites"))],
                [
                    "URIs: mirror+file:/etc/apt/apt-mirrors.txt",
                    "Suites: resolute resolute-updates resolute-backports",
                ],
            )
            self.assertIn("Suites: resolute-security", stanzas[1])
            self.assertIn("Components: main universe restricted multiverse", stanzas[1])

    def test_leaves_a_configured_ubuntu_sources_alone(self) -> None:
        configured = "Types: deb\nURIs: http://archive.ubuntu.com/ubuntu\nSuites: noble\n"
        with tempfile.TemporaryDirectory() as directory:
            root = self.runner_root(directory, configured)
            result = self.run_script(root)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, "")
            sources = root / "etc/apt/sources.list.d/ubuntu.sources"
            self.assertEqual(sources.read_text(), configured)

    def test_refuses_to_run_off_a_hosted_runner(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = self.runner_root(directory, "")
            result = self.run_script(root, GITHUB_ACTIONS="")
            self.assertEqual(result.returncode, 2)
            self.assertEqual((root / "etc/apt/sources.list.d/ubuntu.sources").read_text(), "")


if __name__ == "__main__":
    unittest.main()
