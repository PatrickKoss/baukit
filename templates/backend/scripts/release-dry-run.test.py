#!/usr/bin/env python3
"""Runs release.sh and promote.sh with --dry-run in a scratch clone of the GitOps files, and
check-release.sh against a local Baukit repository."""

import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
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


def commit_all(root: Path, message: str) -> str:
    git(root, "add", ".")
    identity = ["-c", "user.name=test", "-c", "user.email=test@example.invalid"]
    git(root, *identity, "commit", "--quiet", "-m", message)
    return git(root, "rev-parse", "HEAD")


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


def image_builds(stderr: str) -> tuple[list[str], list[str]]:
    """The calls that only ask the registry for images, and the builds."""
    calls = [line for line in stderr.splitlines() if " buildx build " in line]
    asks = [call for call in calls if " --call=outline " in call]
    return asks, [call for call in calls if call not in asks]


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
        commit_all(self.root, message)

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
        asks, builds = image_builds(release.stderr)
        names = pins(self.root, TESTING)
        self.assertEqual((len(asks), len(builds)), (len(names), len(names)), asks + builds)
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

    def script_with_stubbed_tools(
        self, name: str, docker: str = ""
    ) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory() as temporary:
            commands = Path(temporary)
            for command in ("cargo", "cosign", "trivy"):
                self.stub(commands, command, "exit 0")
            digest = "sha256:" + "a" * 64
            self.stub(commands, "docker", f'[ "$2" != imagetools ] || echo {digest}\n{docker}')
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
                    "DOCKER_RETRY_DELAY_SECONDS": "0",
                    "CALLS": str(self.root.parent / f"{self.root.name}-calls"),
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

    def test_a_release_asks_a_failing_registry_again_and_a_missing_image_ends_it(self) -> None:
        self.refuse_in_the_release_check()
        calls = self.root.parent / f"{self.root.name}-calls"
        self.addCleanup(calls.unlink, missing_ok=True)
        images = len(pins(self.root, TESTING))
        for failure, asked, built in (
            ("read: connection reset by peer", images + 1, images),
            ("docker.io/library/rust:0: not found", 1, 0),
        ):
            with self.subTest(failure):
                calls.write_text("", encoding="utf-8")
                result = self.script_with_stubbed_tools(
                    "release.sh",
                    'echo "docker $*" >>"$CALLS"\n'
                    'case "$*" in *" --call=outline "*) ;; *) exit 0 ;; esac\n'
                    '[ "$(grep -c call=outline "$CALLS")" -gt 1 ] && exit 0\n'
                    f'echo "{failure}" >&2\nexit 1',
                )
                self.assertEqual(result.returncode, 1, result.stderr)
                asks, builds = image_builds(calls.read_text(encoding="utf-8"))
                self.assertEqual((len(asks), len(builds)), (asked, built), result.stderr)

    def assert_provenance(self, stderr: str) -> None:
        builds = len(image_builds(stderr)[1])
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


class CheckReleaseTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        base = Path(directory.name)
        self.product, self.baukit = base / "product", base / "baukit"
        self.cargo_home, self.cache = base / "cargo", base / "cache"
        self.commands = base / "commands"
        shutil.copytree(ROOT / "scripts", self.product / "scripts")
        (self.product / "backend").mkdir()
        script = (self.product / "scripts/check-release.sh").read_text(encoding="utf-8")
        match = re.search(r"(?m)^version=v(.+)$", script)
        assert match is not None
        self.version = match.group(1)
        self.executable(self.commands / "cargo", 'echo "$*"; echo release check ran')
        self.executable(self.baukit / "scripts/install-deploy-tools.sh", "echo checkout ran")
        git(self.baukit, "init", "--quiet", "--initial-branch=main")
        self.released = commit_all(self.baukit, "release")
        git(self.baukit, "tag", f"v{self.version}")
        self.lock_published_crate()

    def executable(self, path: Path, body: str) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        path.chmod(0o755)

    def lock(self, *lines: str) -> None:
        package = ["[[package]]", 'name = "baukit-core"', f'version = "{self.version}"', *lines]
        (self.product / "backend/Cargo.lock").write_text("\n".join(package), encoding="utf-8")

    def lock_published_crate(self) -> None:
        info = json.dumps({"git": {"sha1": self.released}}).encode()
        member = tarfile.TarInfo(f"baukit-core-{self.version}/.cargo_vcs_info.json")
        member.size = len(info)
        self.crate = self.cargo_home / f"registry/cache/index/baukit-core-{self.version}.crate"
        self.crate.parent.mkdir(parents=True)
        with tarfile.open(self.crate, "w:gz") as archive:
            archive.addfile(member, io.BytesIO(info))
        checksum = hashlib.sha256(self.crate.read_bytes()).hexdigest()
        self.lock(
            'source = "registry+https://github.com/rust-lang/crates.io-index"',
            f'checksum = "{checksum}"',
        )

    def move_tag(self) -> str:
        (self.baukit / "other").write_text("other code\n", encoding="utf-8")
        moved = commit_all(self.baukit, "other code")
        git(self.baukit, "tag", "--force", f"v{self.version}")
        return moved

    def check(self, **environment: str) -> subprocess.CompletedProcess[str]:
        own = {"BAUKIT_ROOT", "BAUKIT_REGISTRY_ADDRESS"}
        inherited = {name: value for name, value in os.environ.items() if name not in own}
        return subprocess.run(
            ["bash", str(self.product / "scripts/check-release.sh"), "--overlay", "testing"],
            env={
                **inherited,
                "PATH": f"{self.commands}{os.pathsep}{os.environ['PATH']}",
                "CARGO_HOME": str(self.cargo_home),
                "XDG_CACHE_HOME": str(self.cache),
                "GIT_CONFIG_COUNT": "1",
                "GIT_CONFIG_KEY_0": f"url.{self.baukit.as_uri()}.insteadOf",
                "GIT_CONFIG_VALUE_0": "https://github.com/PatrickKoss/baukit.git",
                **environment,
            },
            capture_output=True,
            text=True,
            check=False,
        )

    def assert_ran(self, result: subprocess.CompletedProcess[str]) -> None:
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("checkout ran", result.stderr)
        self.assertIn("release check ran", result.stdout)

    def assert_refused(self, result: subprocess.CompletedProcess[str], *reasons: str) -> None:
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn(" ran\n", result.stdout + result.stderr.replace("Nothing of it ran", ""))
        for reason in reasons:
            self.assertIn(reason, result.stderr)

    def test_the_tag_that_published_the_crates_runs(self) -> None:
        result = self.check()
        self.assert_ran(result)
        self.assertNotIn("--registry-address", result.stdout)

    def test_the_environment_names_another_registry_address(self) -> None:
        address = "registry.example.com=registry.example.com:8443"
        result = self.check(BAUKIT_REGISTRY_ADDRESS=address)
        self.assert_ran(result)
        self.assertIn(f"--registry-address {address} --overlay testing", result.stdout)

    def test_a_moved_tag_is_refused_before_anything_of_it_runs(self) -> None:
        moved = self.move_tag()
        for _ in range(2):
            self.assert_refused(self.check(), moved, self.released)

    def test_a_cached_checkout_of_another_commit_is_refused(self) -> None:
        self.assert_ran(self.check())
        checkout = self.cache / "baukit/checkouts" / f"v{self.version}"
        (checkout / "other").write_text("other code\n", encoding="utf-8")
        changed = commit_all(checkout, "other code")
        self.assert_refused(self.check(), str(checkout), changed, self.released)

    def test_a_crate_that_the_lock_does_not_pin_is_refused(self) -> None:
        self.crate.write_bytes(self.crate.read_bytes() + b"changed")
        self.assert_refused(self.check(), "checksum")

    def test_a_git_dependency_names_the_commit(self) -> None:
        source = f"git+https://github.com/PatrickKoss/baukit.git?tag=v{self.version}"
        self.lock(f'source = "{source}#{self.released}"')
        self.assert_ran(self.check())
        shutil.rmtree(self.cache)
        self.move_tag()
        self.assert_refused(self.check(), self.released)

    def test_without_a_published_crate_only_a_reviewed_checkout_runs(self) -> None:
        self.lock()
        self.assert_refused(self.check(), "BAUKIT_ROOT", "published Baukit crates")
        self.assert_ran(self.check(BAUKIT_ROOT=str(self.baukit)))

    def test_a_lock_of_another_version_is_refused(self) -> None:
        path = self.product / "backend/Cargo.lock"
        text = path.read_text(encoding="utf-8")
        path.write_text(text.replace(f'"{self.version}"', '"0.0.1"'), encoding="utf-8")
        self.assert_refused(self.check(), "0.0.1", self.version)


if __name__ == "__main__":
    unittest.main()
