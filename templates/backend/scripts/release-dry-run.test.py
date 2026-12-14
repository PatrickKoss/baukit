#!/usr/bin/env python3
"""Runs release.sh and promote.sh with --dry-run in a scratch clone of the GitOps files."""

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
COPIED = [
    "scripts",
    "deploy/gitops",
    "deploy/cosign-signing-config.json",
    "osv-scanner.toml",
    "backend/deny.toml",
]
TESTING = "deploy/gitops/testing/release.yaml"
PRODUCTION = "deploy/gitops/production/release.yaml"
PRODUCTION_OVERLAY = "deploy/gitops/production"
PLACEHOLDER = "REPLACE_ME"


def git(root: Path, *arguments: str) -> str:
    return subprocess.run(
        ["git", "-C", str(root), *arguments], check=True, capture_output=True, text=True
    ).stdout.strip()


def tag(root: Path, release_file: str) -> str:
    return subprocess.run(
        [sys.executable, str(root / "scripts/gitops-pins.py"), "tag", str(root / release_file)],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()


def pins(root: Path, release_file: str) -> dict[str, str]:
    listing = subprocess.run(
        [sys.executable, str(root / "scripts/gitops-pins.py"), "list", str(root / release_file)],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return dict(line.split("=", 1) for line in listing.splitlines())


class ReleaseDryRunTest(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        for relative in COPIED:
            source, target = ROOT / relative, self.root / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            if source.is_dir():
                shutil.copytree(source, target, ignore=shutil.ignore_patterns("__pycache__"))
            else:
                shutil.copy2(source, target)
        for path in (self.root / PRODUCTION_OVERLAY).glob("*.yaml"):
            text = path.read_text(encoding="utf-8")
            path.write_text(text.replace(PLACEHOLDER, "filled-in"), encoding="utf-8")
        git(self.root, "init", "--quiet", "--initial-branch=main")
        self.commit("fixture")

    def commit(self, message: str) -> None:
        git(self.root, "add", ".")
        git(
            self.root,
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--quiet",
            "-m",
            message,
        )

    def tearDown(self) -> None:
        self.directory.cleanup()

    def script(self, name: str, *arguments: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", str(self.root / "scripts" / name), "--dry-run", *arguments],
            cwd=self.root,
            capture_output=True,
            text=True,
            check=False,
        )

    def test_release_pins_head_in_testing_and_promote_copies_it(self) -> None:
        source = git(self.root, "rev-parse", "--short=12", "HEAD")
        release = self.script("release.sh")
        self.assertEqual(release.returncode, 0, release.stderr)
        self.assertEqual(tag(self.root, TESTING), source)
        self.assertIn("cosign sign", release.stderr)
        self.assertIn("--target api", release.stderr)
        self.assertIn("--type cyclonedx", release.stderr)
        self.assertIn("--type openvex", release.stderr)
        self.assert_provenance(release.stderr)
        self.assertIn("trivy image", release.stderr)
        self.assert_release_check(release.stderr, "testing")
        self.assertEqual(git(self.root, "status", "--porcelain"), "")

        refused = self.script("promote.sh", "0" * 12)
        self.assertNotEqual(refused.returncode, 0)

        promote = self.script("promote.sh", source)
        self.assertEqual(promote.returncode, 0, promote.stderr)
        self.assertIn("cosign verify", promote.stderr)
        self.assert_release_check(promote.stderr, "production")
        self.assertEqual(tag(self.root, PRODUCTION), source)
        self.assertIn("promote", git(self.root, "log", "-1", "--format=%s"))

    def test_release_builds_each_pinned_image_from_its_dockerfile(self) -> None:
        source = git(self.root, "rev-parse", "--short=12", "HEAD")
        release = self.script("release.sh")
        self.assertEqual(release.returncode, 0, release.stderr)
        lines = release.stderr.splitlines()
        builds = [line for line in lines if " buildx build " in line]
        names = pins(self.root, TESTING)
        self.assertEqual(len(builds), len(names), builds)
        for name in names:
            with self.subTest(image=name):
                tag = f"-{name}:{source} "
                build = next(line for line in builds if tag in line)
                self.assertTrue(build.endswith(f" --push {self.root}"), build)
                if name == "web":
                    self.assertIn(f"--file {self.root}/web/Dockerfile ", build)
                    self.assertNotIn("--target", build)
                else:
                    self.assertIn(f"--file {self.root}/backend/Dockerfile --target {name} ", build)
                signed = [line for line in lines if line.startswith("+ cosign sign ")]
                self.assertTrue([line for line in signed if f"-{name}@sha256:" in line], signed)
        promote = self.script("promote.sh")
        self.assertEqual(promote.returncode, 0, promote.stderr)
        self.assertEqual(pins(self.root, PRODUCTION), pins(self.root, TESTING))

    def assert_release_check(self, stderr: str, overlay: str) -> None:
        check = f"+ bash {self.root}/scripts/check-release.sh --overlay {overlay}"
        self.assertIn(check, stderr.splitlines())

    def stub(self, directory: Path, name: str, body: str) -> None:
        path = directory / name
        path.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        path.chmod(0o755)

    def refuse_in_the_release_check(self) -> None:
        for path in (self.root / "deploy/gitops").rglob("*.enc.yaml"):
            text = path.read_text(encoding="utf-8")
            path.write_text(f"{text}sops:\n  mac: ENC[stub]\n", encoding="utf-8")
        (self.root / "deploy/cosign.pub").write_text("stub\n", encoding="utf-8")
        checker = self.root / "scripts/check-release.sh"
        checker.write_text('echo "refused $*" >&2\nexit 1\n', encoding="utf-8")
        self.commit("a release check that refuses")

    def script_with_stubbed_tools(self, name: str) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory() as temporary:
            commands = Path(temporary)
            for command in ("cargo", "cosign", "trivy"):
                self.stub(commands, command, "exit 0")
            digest = "sha256:" + "a" * 64
            self.stub(commands, "docker", f'[ "$2" != imagetools ] || echo {digest}')
            return subprocess.run(
                ["bash", str(self.root / "scripts" / name)],
                cwd=self.root,
                env={
                    **os.environ,
                    "PATH": f"{commands}{os.pathsep}{os.environ['PATH']}",
                    "COSIGN_PRIVATE_KEY": "stub",
                    "COSIGN_PASSWORD": "",
                    "REGISTRY_TOKEN": "",
                    "LAB_REGISTRY_TOKEN": "",
                },
                capture_output=True,
                text=True,
                check=False,
            )

    def test_a_failed_release_check_restores_the_pins(self) -> None:
        self.assertEqual(self.script("release.sh").returncode, 0)
        self.refuse_in_the_release_check()
        before = git(self.root, "rev-parse", "HEAD")
        for name, overlay in (("release.sh", "testing"), ("promote.sh", "production")):
            with self.subTest(script=name):
                result = self.script_with_stubbed_tools(name)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn(f"refused --overlay {overlay}", result.stderr)
                self.assertEqual(git(self.root, "rev-parse", "HEAD"), before)
                self.assertEqual(git(self.root, "status", "--porcelain"), "")

    def assert_provenance(self, stderr: str) -> None:
        builds = len([line for line in stderr.splitlines() if " buildx build " in line])
        lines = [line for line in stderr.splitlines() if "--type slsaprovenance1" in line]
        attests = [line for line in lines if line.startswith("+ cosign attest ")]
        verifies = [line for line in lines if line.startswith("+ cosign verify-attestation ")]
        self.assertGreater(builds, 0)
        self.assertEqual(len(attests), builds)
        self.assertEqual(len(verifies), builds)
        for line in attests:
            self.assertRegex(line, r"--predicate \S+\.slsa\.json \S+@sha256:[0-9a-f]{64}$")
        for line in verifies:
            self.assertIn("--key ", line)

    def test_promote_refuses_production_placeholders_and_names_them(self) -> None:
        self.assertEqual(self.script("release.sh").returncode, 0)
        shipped = sorted((ROOT / PRODUCTION_OVERLAY).glob("*.yaml"))
        for source in shipped:
            shutil.copy2(source, self.root / PRODUCTION_OVERLAY / source.name)
        self.commit("restore the shipped production overlay")
        before = (self.root / PRODUCTION).read_text(encoding="utf-8")

        promote = self.script("promote.sh")
        self.assertNotEqual(promote.returncode, 0)
        held = [path for path in shipped if PLACEHOLDER in path.read_text(encoding="utf-8")]
        self.assertTrue(held)
        for path in held:
            self.assertIn(f"{self.root / PRODUCTION_OVERLAY / path.name}:", promote.stderr)
        secret = (ROOT / PRODUCTION_OVERLAY / "runtime-secret.enc.yaml").read_text(encoding="utf-8")
        line = next(
            number
            for number, text in enumerate(secret.splitlines(), start=1)
            if text.strip().endswith(f"__DATABASE__URL: {PLACEHOLDER}")
        )
        key = secret.splitlines()[line - 1].strip().partition(":")[0]
        self.assertIn(f"runtime-secret.enc.yaml:{line} {key}\n", promote.stderr)
        self.assertNotIn("postgres-dedicated", promote.stderr)
        self.assertEqual((self.root / PRODUCTION).read_text(encoding="utf-8"), before)
        self.assertEqual(git(self.root, "status", "--porcelain"), "")

    def test_release_refuses_a_dirty_tree(self) -> None:
        (self.root / "untracked").write_text("x\n", encoding="utf-8")
        self.assertEqual(self.script("release.sh").returncode, 2)


if __name__ == "__main__":
    unittest.main()
