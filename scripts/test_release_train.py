from __future__ import annotations

import json
import os
import re
import shlex
import shutil
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path

from process_runner import run_process
from release_packages import cut_package_changelog

INSTALL_PREFIX = "cargo install --git https://github.com/PatrickKoss/baukit --tag v"
ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/release-train.sh"
LOGGING_CARGO = '#!/bin/sh\nprintf "%s\\n" "$*" >> "$TEST_REPO_ROOT/cargo.calls"\n'
STALE_TREE_CARGO = (
    "#!/bin/sh\n"
    'case "$*" in *bless_snapshots*)\n'
    '  printf "1111  src/unblessed.rs\\n" >> "$TEST_REPO_ROOT/cli/tests/snapshots/backend.tree";;\n'
    "esac\n"
)


def shell_order(script: str) -> list[str]:
    match = re.search(r"^ORDER=\((.*?)^\)", (ROOT / script).read_text(), re.MULTILINE | re.DOTALL)
    if match is None:
        raise AssertionError(f"{script} must declare ORDER")
    return shlex.split(match[1], comments=True)


def crate_dependencies(manifest: dict, workspace: dict) -> set[str]:
    dependencies = set()
    for group in ("dependencies", "build-dependencies"):
        for alias, declared in manifest.get(group, {}).items():
            requirement = declared
            if isinstance(declared, dict) and declared.get("workspace") is True:
                requirement = workspace["dependencies"][alias]
            name = requirement.get("package", alias) if isinstance(requirement, dict) else alias
            if name.startswith("baukit-"):
                dependencies.add(name)
    for target in manifest.get("target", {}).values():
        dependencies.update(crate_dependencies(target, workspace))
    return dependencies


class ReleaseInventoryTest(unittest.TestCase):
    def test_fixed_group_and_publish_order_cover_every_package_directory(self) -> None:
        directories = sorted(
            path for path in (ROOT / "typescript/packages").iterdir() if path.is_dir()
        )
        packages = [json.loads((path / "package.json").read_text())["name"] for path in directories]
        config = json.loads((ROOT / "typescript/.changeset/config.json").read_text())
        self.assertEqual(len(config["fixed"]), 1)
        self.assertCountEqual(config["fixed"][0], packages)
        self.assertCountEqual(
            shell_order("scripts/publish-packages.sh"), [path.name for path in directories]
        )

    def test_package_publish_order_follows_dependencies_and_peers(self) -> None:
        order = shell_order("scripts/publish-packages.sh")
        manifests = [ROOT / "typescript/packages" / name / "package.json" for name in order]
        packages = [json.loads(path.read_text()) for path in manifests]
        positions = {package["name"]: index for index, package in enumerate(packages)}
        for package in packages:
            dependencies = {
                name
                for group in ("dependencies", "peerDependencies", "optionalDependencies")
                for name in package.get(group, {})
                if name.startswith("@baukit/")
            }
            for dependency in sorted(dependencies):
                with self.subTest(package=package["name"], dependency=dependency):
                    self.assertIn(dependency, positions)
                    self.assertLess(positions[dependency], positions[package["name"]])

    def test_release_plz_and_publish_order_cover_every_crate_directory(self) -> None:
        directories = sorted(path for path in (ROOT / "rust/crates").iterdir() if path.is_dir())
        crates = [
            tomllib.loads((path / "Cargo.toml").read_text())["package"]["name"]
            for path in directories
        ]
        config = tomllib.loads((ROOT / "rust/release-plz.toml").read_text())
        self.assertCountEqual([package["name"] for package in config["package"]], crates)
        self.assertCountEqual(
            shell_order("scripts/publish-crates.sh"), [path.name for path in directories]
        )

    def test_crate_publish_order_follows_dependencies(self) -> None:
        order = shell_order("scripts/publish-crates.sh")
        positions = {name: index for index, name in enumerate(order)}
        workspace = tomllib.loads((ROOT / "rust/Cargo.toml").read_text())["workspace"]
        for crate in order:
            manifest = tomllib.loads((ROOT / "rust/crates" / crate / "Cargo.toml").read_text())
            for dependency in sorted(crate_dependencies(manifest, workspace)):
                with self.subTest(crate=crate, dependency=dependency):
                    self.assertIn(dependency, positions)
                    self.assertLess(positions[dependency], positions[crate])


class ReleaseTrainCorepackTest(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        for path in (ROOT / "typescript/packages").glob("*/package.json"):
            destination = self.root / path.relative_to(ROOT)
            destination.parent.mkdir(parents=True)
            shutil.copyfile(path, destination)
        (self.root / "scripts").mkdir()
        shutil.copyfile(
            ROOT / "scripts/release_packages.py", self.root / "scripts/release_packages.py"
        )

    def test_release_train_uses_corepack_in_the_typescript_workspace(self) -> None:
        self.check_train("minor")

    def test_train_changeset_includes_a_new_package_without_a_script_edit(self) -> None:
        directory = self.root / "typescript/packages/release-test"
        directory.mkdir()
        (directory / "package.json").write_text(json.dumps({"name": "@baukit/release-test"}))
        self.check_train("patch")

    def check_train(self, bump: str) -> None:
        root = self.root
        (root / "typescript/.changeset").mkdir()
        (root / "rust").mkdir()
        (root / "rust/Cargo.toml").write_text('[workspace.package]\nversion = "0.6.0"\n')
        self.executable(root / "scripts/check-version-coherence.py", "#!/bin/sh\nexit 0\n")
        binaries = root / "bin"
        binaries.mkdir()
        self.executable(
            binaries / "git",
            '#!/bin/sh\ncase "$1" in\n'
            'rev-parse) printf "%s\\n" "$TEST_REPO_ROOT";;\n'
            "status) exit 0;;\nesac\n",
        )
        self.executable(
            binaries / "corepack",
            '#!/bin/sh\nprintf "%s\\n" "$PWD" "$@" > "$TEST_COREPACK_LOG"\nexit 17\n',
        )
        self.executable(binaries / "pnpm", "#!/bin/sh\nexit 99\n")
        self.executable(binaries / "cargo", "#!/bin/sh\nexit 0\n")
        log = root / "corepack.log"
        environment = {
            **os.environ,
            "PATH": f"{binaries}:{os.environ['PATH']}",
            "TEST_REPO_ROOT": str(root),
            "TEST_COREPACK_LOG": str(log),
        }
        result = run_process(
            ["bash", str(SCRIPT), bump],
            env=environment,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 17, result.stderr)
        self.assertEqual(
            log.read_text().splitlines(),
            [str(root / "typescript"), "pnpm", "version-packages"],
        )
        changeset = (root / "typescript/.changeset/release-train.md").read_text()
        self.assertCountEqual(
            changeset.split("---")[1].strip().splitlines(),
            [
                f"'{json.loads(path.read_text())['name']}': {bump}"
                for path in (root / "typescript/packages").glob("*/package.json")
            ],
        )
        next_version = "0.7.0" if bump == "minor" else "0.6.1"
        self.assertIn(f"Release the coordinated baukit {next_version} train.", changeset)

    @staticmethod
    def executable(path: Path, contents: str) -> None:
        path.write_text(contents)
        path.chmod(0o755)


class ReleasePackageChangelogTest(unittest.TestCase):
    def test_cuts_notes_when_changesets_prepends_the_new_release(self):
        source = (
            "# Package\n\n## 0.9.1\n\n- Generated release note.\n\n"
            "## [Unreleased]\n\n- Product fix.\n\n## 0.9.0\n\n- Previous release.\n"
        )
        result = cut_package_changelog(source, "0.9.1")
        pending, history = result.split("## 0.9.1", 1)
        self.assertEqual(pending, "# Package\n\n## [Unreleased]\n\n")
        release, previous = history.split("## 0.9.0", 1)
        self.assertIn("- Product fix.", release)
        self.assertIn("- Generated release note.", release)
        self.assertNotIn("Product fix", previous)
        self.assertIn("- Previous release.", previous)

    def test_adds_an_empty_unreleased_section_for_a_new_package(self):
        source = "# Package\n\n## 0.9.1\n\n- First release.\n"
        self.assertEqual(
            cut_package_changelog(source, "0.9.1"),
            "# Package\n\n## Unreleased\n\n## 0.9.1\n\n- First release.\n",
        )

    def test_rejects_a_missing_or_duplicate_new_release(self):
        for source in (
            "## Unreleased\n\n- Product fix.\n\n## 0.9.0\n\n- Old fix.\n",
            "## Unreleased\n\n- Product fix.\n\n## 0.9.1\n\n- One release.\n\n## 0.9.1\n\n- "
            "Duplicate release.\n",
        ):
            with (
                self.subTest(source=source),
                self.assertRaisesRegex(ValueError, "missing the new release heading"),
            ):
                cut_package_changelog(source, "0.9.1")


class ReleaseTrainFilesTest(unittest.TestCase):
    def test_every_changelog_has_an_unreleased_section_that_the_train_can_cut(self):
        for pattern in (
            "rust/crates/*/CHANGELOG.md",
            "cli/CHANGELOG.md",
            "templates/**/CHANGELOG.md",
            "deploy/chart/baukit-app/CHANGELOG.md",
            "deploy/platform/CHANGELOG.md",
        ):
            changelogs = sorted(ROOT.glob(pattern))
            self.assertTrue(changelogs, pattern)
            for path in changelogs:
                with self.subTest(path=path.relative_to(ROOT)):
                    cuts = re.findall(r"## (?:\[Unreleased\]|Unreleased)\n\n", path.read_text())
                    self.assertEqual(len(cuts), 1)

    def test_shipped_package_notes_are_in_their_first_release_sections(self):
        navigation = (ROOT / "typescript/packages/navigation/CHANGELOG.md").read_text()
        sections = re.split(r"^## ", navigation, flags=re.MULTILINE)
        pending = [section for section in sections if section.startswith("[Unreleased]\n")]
        self.assertEqual(len(pending), 1)
        menu_focus = [
            section for section in sections if "Remove web menus before restoring focus" in section
        ]
        self.assertEqual(len(menu_focus), 1)
        self.assertFalse(menu_focus[0].startswith(("0.9.0\n", "0.8.0\n")))
        shipped = next(section for section in sections if section.startswith("0.8.0\n"))
        self.assertIn("Run native menu callbacks after dismissal", shipped)
        self.assertNotIn("Run native menu callbacks after dismissal", pending[0])
        for path in (ROOT / "typescript/packages").glob("*/CHANGELOG.md"):
            with self.subTest(path=path):
                sections = re.split(r"^## ", path.read_text(), flags=re.MULTILINE)
                pending = [
                    section
                    for section in sections
                    if section.startswith(("Unreleased\n", "[Unreleased]\n"))
                ]
                self.assertEqual(len(pending), 1)
                self.assertNotIn("Publish the TypeScript sources referenced", pending[0])

    def test_authentication_template_notes_have_release_boundaries(self):
        for relative in (
            "templates/web/__auth__/web/CHANGELOG.md",
            "templates/mobile/__auth__/mobile/CHANGELOG.md",
        ):
            source = (ROOT / relative).read_text()
            pending, history = source.split("## [0.9.0] - 2026-10-07", 1)
            self.assertNotIn("Select the {{ context.auth_provider }}", pending)
            self.assertIn("Select the {{ context.auth_provider }}", history)
        source = (ROOT / "templates/backend/__auth__/keycloak/CHANGELOG.md").read_text()
        pending, history = source.split("## [0.7.3] - 2026-10-05", 1)
        self.assertNotIn("Reconcile confidential backend clients", pending)
        self.assertIn("Reconcile confidential backend clients", history)

    def test_common_template_records_shipped_entries_and_pending_fixes(self):
        source = (ROOT / "templates/common/CHANGELOG.md").read_text()
        pending, history = source.split("## [0.7.0] - 2026-10-04", 1)
        shipped, previous = history.split("## [0.6.0] - 2026-10-02", 1)
        self.assertIn("React and the react-dom override", pending)
        self.assertIn("Update pnpm to 12.9.1", shipped)
        self.assertIn("development Keycloak image", shipped)
        self.assertNotIn("Changed generated API DTOs", shipped)
        self.assertIn("Changed generated API DTOs", previous)
        self.assertIn("Changed `backend/Dockerfile`", previous)
        self.assertNotIn("pinned pnpm to 12.7.0", source)

    def test_template_changelog_separates_072_and_073(self):
        source = (ROOT / "templates/common/CHANGELOG.md").read_text()
        newer, older = source.split("## [0.7.2] - 2026-10-05", 1)
        shipped = older.split("## [0.7.1]", 1)[0]
        self.assertIn("Reconcile confidential backend clients", newer)
        self.assertNotIn("Scroll native smoke flows", newer)
        self.assertIn("Scroll native smoke flows", shipped)
        self.assertIn("Return mobile OIDC callbacks", shipped)
        self.assertNotIn("Reconcile confidential backend clients", shipped)

    def test_cli_changelog_separates_pending_and_shipped_080_entries(self):
        source = (ROOT / "cli/CHANGELOG.md").read_text()
        pending, history = source.split("## [0.8.0] - 2026-10-07", 1)
        shipped, earlier = history.split("## Earlier releases", 1)
        self.assertIn("Cut CLI release notes", pending)
        self.assertNotIn("Breaking: `--mcp`", pending)
        self.assertIn("Breaking: `--mcp`", shipped)
        self.assertIn("JWT-only authentication policy", shipped)
        self.assertIn("Android QA timeout errors", shipped)
        self.assertNotIn("Add `--pwa`", shipped)
        self.assertIn("Add `--pwa`", earlier)

    def test_cli_changelog_separates_pending_and_shipped_090_entries(self):
        source = (ROOT / "cli/CHANGELOG.md").read_text()
        pending, history = source.split("## [0.9.0] - 2026-10-07", 1)
        shipped, older = history.split("## [0.8.0] - 2026-10-07", 1)
        self.assertIn("Cut CLI release notes", shipped)
        self.assertIn("Register generated MCP services", shipped)
        self.assertNotIn("Cut CLI release notes", pending)
        self.assertNotIn("Breaking: `--mcp`", shipped)
        self.assertIn("Breaking: `--mcp`", older)

    def test_patch_train_rejects_uncut_cli_entries(self):
        self.check_patch_train(
            "## [Unreleased]\n\n- Pending template fix.\n",
            False,
            {"cli/CHANGELOG.md": "## [Unreleased]\n- Pending CLI fix.\n"},
        )

    def test_patch_train_rejects_a_missing_cli_unreleased_heading(self):
        self.check_patch_train(
            "## [Unreleased]\n\n- Pending template fix.\n",
            False,
            {"cli/CHANGELOG.md": "## [0.7.0] - 2026-10-04\n\n- Shipped CLI fix.\n"},
        )

    def test_patch_train_rejects_uncut_crate_entries(self):
        self.check_patch_train(
            "## [Unreleased]\n\n- Pending template fix.\n",
            False,
            {"rust/crates/baukit-core/CHANGELOG.md": "## [Unreleased]\n- Pending crate fix.\n"},
        )

    def test_patch_train_rejects_uncut_chart_entries(self):
        self.check_patch_train(
            "## [Unreleased]\n\n- Pending template fix.\n",
            False,
            {"deploy/chart/baukit-app/CHANGELOG.md": "## [Unreleased]\n- Pending chart fix.\n"},
        )

    def test_patch_train_rejects_uncut_package_entries(self):
        self.check_patch_train(
            "## [Unreleased]\n\n- Pending template fix.\n",
            False,
            {
                "typescript/packages/analytics-core/CHANGELOG.md": "## Unreleased\n- Pending "
                "package fix.\n"
            },
        )

    def test_patch_train_rejects_duplicate_package_unreleased_sections(self):
        self.check_patch_train(
            "## [Unreleased]\n\n- Pending template fix.\n",
            False,
            {
                "typescript/packages/analytics-core/CHANGELOG.md": "## Unreleased\n\n- One "
                "fix.\n\n## [Unreleased]\n\n- Another fix.\n"
            },
        )

    def test_patch_train_rejects_uncut_authentication_template_entries(self):
        self.check_patch_train(
            "## [Unreleased]\n\n- Pending template fix.\n",
            False,
            {"templates/web/__auth__/web/CHANGELOG.md": "## Unreleased\n- Pending web fix.\n"},
        )

    def test_patch_train_cuts_template_changelog_and_updates_cli_tags(self):
        self.check_patch_train("## [Unreleased]\n\n- Pending template fix.\n", True)

    def test_patch_train_rejects_uncut_template_entries(self):
        self.check_patch_train("## [Unreleased]\n- Pending template fix.\n", False)

    def test_patch_train_blesses_snapshot_trees_before_and_after_the_bump(self):
        calls = self.check_patch_train("## [Unreleased]\n\n- Pending template fix.\n", True)
        bless = "run --manifest-path cli/Cargo.toml --example bless_snapshots"
        clean = "clean --manifest-path cli/Cargo.toml -p baukit-cli"
        self.assertEqual([call for call in calls if call in (bless, clean)], [clean, bless] * 2)

    def test_patch_train_rejects_snapshot_trees_stale_before_the_bump(self):
        self.check_patch_train(
            "## [Unreleased]\n\n- Pending template fix.\n",
            False,
            cargo_script=STALE_TREE_CARGO,
            failure_message="golden snapshot trees are stale before the version bump",
        )

    def check_patch_train(
        self,
        changelog: str,
        succeeds: bool,
        changelog_overrides: dict[str, str] | None = None,
        cargo_script: str = LOGGING_CARGO,
        failure_message: str = "still has uncut Unreleased entries",
    ) -> list[str]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for relative in [
                "scripts/release-train.sh",
                "scripts/release_packages.py",
                "scripts/check-example-lockfiles.py",
                "scripts/process_runner.py",
                "scripts/cli_install.py",
                "scripts/step_count.py",
                "templates/common/CHANGELOG.md",
                "README.md",
            ]:
                destination = root / relative
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / relative, destination)
            files = {
                "rust/Cargo.toml": '[workspace.package]\nversion = "0.7.0"\n',
                "cli/CHANGELOG.md": "## [Unreleased]\n\n- Pending CLI fix.\n\n## [0.7.0] - "
                "2026-10-04\n\n- Shipped CLI fix.\n",
                "cli/Cargo.toml": '[package]\nname = "baukit-cli"\nversion = "0.7.0"\n',
                "rust/crates/baukit-core/CHANGELOG.md": "## [Unreleased]\n\n- Pending crate fix.\n",
                "typescript/packages/analytics-core/package.json": json.dumps(
                    {"name": "@baukit/analytics-core", "version": "0.7.1"}
                ),
                "typescript/packages/analytics-core/CHANGELOG.md": "# "
                "@baukit/analytics-core\n\n## Unreleased\n\n- Pending package fix.\n\n## "
                "0.7.0\n\n- Previous package fix.\n",
                "templates/web/__auth__/web/CHANGELOG.md": "## Unreleased\n\n- Pending web fix.\n",
                "deploy/chart/baukit-app/Chart.yaml": 'version: 0.7.0\nappVersion: "0.7.0"\n',
                "deploy/chart/baukit-app/CHANGELOG.md": "## [Unreleased]\n\n- Pending chart fix.\n",
                "deploy/platform/CHANGELOG.md": "## [Unreleased]\n\n- Pending platform fix.\n",
                "deploy/observability/Chart.yaml": 'version: 0.7.0\nappVersion: "0.7.0"\n',
                "deploy/observability-platform/Chart.yaml": 'version: 0.7.0\nappVersion: "0.7.0"\n',
                "cli/tests/snapshots/backend.tree": "0000  baukit.toml\n",
            }
            for relative, source in files.items():
                path = root / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(source)
            for relative, source in (changelog_overrides or {}).items():
                path = root / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(source)
            (root / "typescript/.changeset").mkdir()
            (root / "templates/common/CHANGELOG.md").write_text(
                changelog
                + "\n## [0.7.0] - 2026-10-04\n\n- Previous fix.\n\n## [0.6.0] - 2026-10-02\n"
            )
            before = (root / "templates/common/CHANGELOG.md").read_text()
            binaries = root / "bin"
            binaries.mkdir()
            executable = ReleaseTrainCorepackTest.executable
            real_git = shutil.which("git")
            self.assertIsNotNone(real_git)
            run_process([real_git, "init", "--quiet", str(root)], check=True)
            run_process([real_git, "add", "."], cwd=root, check=True)
            executable(
                binaries / "git",
                '#!/bin/sh\ncase "$1" in\nrev-parse) printf "%s\\n" '
                '"$TEST_REPO_ROOT";;\nstatus) exit 0;;\n*) exec '
                + shlex.quote(real_git)
                + ' "$@";;\nesac\n',
            )
            executable(
                binaries / "corepack",
                """#!/bin/sh
printf '%s\\n' "$*" >> "$TEST_REPO_ROOT/corepack.calls"
[ "$2" = version-packages ] || exit 0
python3 - <<'PYTHON'
from pathlib import Path
path = Path("packages/analytics-core/CHANGELOG.md")
source = path.read_text()
heading = "## 0.7.1\\n\\n- Release the coordinated train.\\n\\n"
source = source.replace("## ", heading + "## ", 1)
path.write_text(source)
PYTHON
""",
            )
            executable(binaries / "cargo", cargo_script)
            executable(binaries / "node", "#!/bin/sh\nprintf '0.7.1\\n'\n")
            executable(root / "scripts/check-version-coherence.py", "#!/bin/sh\nexit 0\n")
            environment = {
                **os.environ,
                "PATH": f"{binaries}:{os.environ['PATH']}",
                "TEST_REPO_ROOT": str(root),
                "RELEASE_DATE": "2026-10-05",
            }
            result = run_process(
                ["bash", str(root / "scripts/release-train.sh"), "patch"],
                cwd=root,
                env=environment,
                capture_output=True,
                text=True,
                check=False,
            )
            if not succeeds:
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(failure_message, result.stderr)
                self.assertNotIn("Prepared v", result.stdout)
                for relative in changelog_overrides or {}:
                    self.assertIn(relative, result.stderr)
                return []
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(
                (root / "corepack.calls").read_text().splitlines(),
                ["pnpm version-packages", "pnpm install --lockfile-only"],
            )
            after = (root / "templates/common/CHANGELOG.md").read_text()
            self.assertEqual(
                after,
                before.replace(
                    "## [Unreleased]\n\n", "## [Unreleased]\n\n## [0.7.1] - 2026-10-05\n\n", 1
                ),
            )
            cli_changelog = (root / "cli/CHANGELOG.md").read_text()
            self.assertEqual(
                cli_changelog,
                "## [Unreleased]\n\n## [0.7.1] - 2026-10-05\n\n- Pending CLI fix.\n\n## [0.7.0] "
                "- 2026-10-04\n\n- Shipped CLI fix.\n",
            )
            chart_changelog = (root / "deploy/chart/baukit-app/CHANGELOG.md").read_text()
            self.assertEqual(
                chart_changelog,
                "## [Unreleased]\n\n## [0.7.1] - 2026-10-05\n\n- Pending chart fix.\n",
            )
            self.assertEqual(
                (root / "deploy/platform/CHANGELOG.md").read_text(),
                "## [Unreleased]\n\n## [0.7.1] - 2026-10-05\n\n- Pending platform fix.\n",
            )
            package_changelog = (
                root / "typescript/packages/analytics-core/CHANGELOG.md"
            ).read_text()
            self.assertEqual(
                package_changelog,
                "# @baukit/analytics-core\n\n## Unreleased\n\n## 0.7.1\n\n- Pending package "
                "fix.\n\n- Release the coordinated train.\n\n## 0.7.0\n\n- Previous package "
                "fix.\n",
            )
            self.assertEqual(
                (root / "templates/web/__auth__/web/CHANGELOG.md").read_text(),
                "## Unreleased\n\n## [0.7.1] - 2026-10-05\n\n- Pending web fix.\n",
            )
            self.assertEqual(after.count("## [0.7.0]"), 1)
            self.assertEqual(after.count("## [0.6.0]"), 1)
            self.assertIn("--tag v0.7.1 --locked baukit-cli", (root / "README.md").read_text())
            self.assertEqual((root / "templates/VERSION").read_text(), "0.7.1\n")
            return (root / "cargo.calls").read_text().splitlines()


class ReleaseTrainExampleLockfilesTest(unittest.TestCase):
    RUST_EXAMPLE = ("--manifest-path", "examples/rust-app/Cargo.toml")
    CHECK = ("python3", "scripts/check-example-lockfiles.py")

    def test_patch_train_refreshes_discovered_example_lockfiles(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.prepare_repo(root)
            environment = {**os.environ, "CI": "true", "CARGO_BUILD_JOBS": "6"}
            self.install_and_commit_fixture(root, environment)
            unrelated = (root / "examples/unrelated/pnpm-lock.yaml").read_bytes()
            result = self.run_command(
                root, environment, "bash", "scripts/release-train.sh", "patch"
            )
            self.assertIn("Prepared v0.7.2", result.stdout)
            self.assertIn(
                "| Baukit | 0.7.2 |", (root / "docs/platform/compatibility-matrix.md").read_text()
            )
            for path in (root / "typescript/packages").glob("*/CHANGELOG.md"):
                source = path.read_text()
                pending, history = source.split("## 0.7.2", 1)
                self.assertIn("## Unreleased\n\n", pending)
                self.assertNotIn("Pending package fix", pending)
                self.assertIn("Pending package fix", history)
            for example in ("examples/first", "examples/nested/second"):
                lockfile = root / example / "pnpm-lock.yaml"
                self.assertIn("^0.7.2", lockfile.read_text())
                self.assertNotIn("^0.7.1", lockfile.read_text())
            self.assertEqual((root / "examples/unrelated/pnpm-lock.yaml").read_bytes(), unrelated)
            self.assertIn(
                'name = "baukit-core"\nversion = "0.7.2"',
                (root / "examples/rust-app/Cargo.lock").read_text(),
            )
            self.run_command(root, environment, "cargo", "metadata", "--locked", *self.RUST_EXAMPLE)
            self.run_command(root, environment, *self.CHECK)
            suite = json.loads((root / "typescript/packages/suite-client/package.json").read_text())
            self.assertEqual(
                suite["peerDependencies"],
                {
                    "@baukit/integrations-client": "^0.7.2",
                    "@baukit/localization-core": "^0.7.2",
                },
            )
            self.assertEqual(suite["devDependencies"]["@baukit/integrations-client"], "workspace:*")
            suite_path = root / "typescript/packages/suite-client/package.json"
            for invalid_range in ("^0.7.1", "workspace:*"):
                suite["peerDependencies"]["@baukit/localization-core"] = invalid_range
                suite_path.write_text(json.dumps(suite))
                stale_peer = run_process(
                    ["python3", "scripts/check-version-coherence.py"],
                    cwd=root,
                    env=environment,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertNotEqual(stale_peer.returncode, 0)
                self.assertIn(
                    "@baukit/suite-client peerDependencies requires @baukit/localization-core",
                    stale_peer.stderr,
                )
            suite["peerDependencies"]["@baukit/localization-core"] = "^0.7.2"
            suite_path.write_text(json.dumps(suite))
            self.run_command(root, environment, "python3", "scripts/check-version-coherence.py")
            adapter = root / "typescript/packages/adapter/package.json"
            manifest = json.loads(adapter.read_text())
            manifest["peerDependencies"]["@baukit/data-contracts"] = ">=0.7.2"
            adapter.write_text(json.dumps(manifest))
            stale = run_process(
                self.CHECK, cwd=root, env=environment, capture_output=True, text=True, check=False
            )
            self.assertNotEqual(stale.returncode, 0)
            self.assertIn("ERR_PNPM_OUTDATED_LOCKFILE", stale.stdout + stale.stderr)
            self.run_command(root, environment, *self.CHECK, "--refresh")
            self.run_command(root, environment, *self.CHECK)
            (root / "examples/first/pnpm-lock.yaml").unlink()
            missing = run_process(
                self.CHECK, cwd=root, env=environment, capture_output=True, text=True, check=False
            )
            self.assertNotEqual(missing.returncode, 0)
            self.assertIn("Missing pnpm-lock.yaml for examples/first", missing.stderr)

    def install_and_commit_fixture(self, root: Path, environment: dict[str, str]) -> None:
        self.run_command(
            root,
            environment,
            "corepack",
            "pnpm",
            "--dir",
            "typescript",
            "install",
            "--no-frozen-lockfile",
            "--ignore-scripts",
        )
        for example in ("examples/first", "examples/nested/second"):
            self.run_command(
                root,
                environment,
                "corepack",
                "pnpm",
                "--dir",
                example,
                "install",
                "--lockfile-only",
                "--no-frozen-lockfile",
                "--ignore-scripts",
            )
        self.run_command(root, environment, "cargo", "generate-lockfile", *self.RUST_EXAMPLE)
        self.run_command(root, environment, *self.CHECK)
        self.run_command(root, environment, "git", "init", "--quiet")
        self.run_command(root, environment, "git", "add", ".")
        self.run_command(
            root,
            environment,
            "git",
            "-c",
            "user.name=release-test",
            "-c",
            "user.email=release-test@invalid",
            "commit",
            "--quiet",
            "-m",
            "test fixture",
        )

    @staticmethod
    def prepare_repo(root: Path) -> None:
        for relative in (
            "scripts/release-train.sh",
            "scripts/release_packages.py",
            "scripts/check-example-lockfiles.py",
            "scripts/process_runner.py",
            "scripts/cli_install.py",
            "scripts/check-version-coherence.py",
            "scripts/step_count.py",
        ):
            destination = root / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / relative, destination)
        workspace = json.loads((ROOT / "typescript/package.json").read_text())
        package_manager = workspace["packageManager"]
        changesets = workspace["devDependencies"]["@changesets/cli"]
        files = {
            ".gitignore": "node_modules/\n",
            "package.json": json.dumps({"private": True, "packageManager": package_manager}),
            "rust/Cargo.toml": (
                '[workspace]\nmembers = ["crates/baukit-core"]\nresolver = "2"\n'
                '[workspace.package]\nversion = "0.7.1"\nlicense = "MIT"\n'
                "[workspace.dependencies]\n"
            ),
            "rust/release-plz.toml": (
                '[[package]]\nname = "baukit-core"\n'
                'version_group = "baukit-release-train"\npublish = false\n'
            ),
            "rust/crates/baukit-core/Cargo.toml": (
                '[package]\nname = "baukit-core"\nversion.workspace = true\nedition = "2021"\n'
            ),
            "rust/crates/baukit-core/src/lib.rs": 'pub const NAME: &str = "baukit-core";\n',
            "rust/crates/baukit-core/CHANGELOG.md": "## [Unreleased]\n\n- Pending fix.\n",
            "cli/Cargo.toml": (
                '[package]\nname = "baukit-cli"\nversion = "0.7.1"\nedition = "2021"\n'
            ),
            "cli/src/main.rs": "fn main() {}\n",
            "cli/examples/bless_snapshots.rs": "fn main() {}\n",
            "cli/CHANGELOG.md": "## [Unreleased]\n\n- Pending CLI fix.\n",
            "templates/common/CHANGELOG.md": "## [Unreleased]\n\n- Pending fix.\n",
            "templates/VERSION": "0.7.1\n",
            "deploy/chart/baukit-app/Chart.yaml": 'version: 0.7.1\nappVersion: "0.7.1"\n',
            "deploy/chart/baukit-app/CHANGELOG.md": "## [Unreleased]\n\n- Pending chart fix.\n",
            "deploy/platform/CHANGELOG.md": "## [Unreleased]\n\n- Pending platform fix.\n",
            "deploy/observability/Chart.yaml": 'version: 0.7.1\nappVersion: "0.7.1"\n',
            "deploy/observability-platform/Chart.yaml": 'version: 0.7.1\nappVersion: "0.7.1"\n',
            "README.md": f"{INSTALL_PREFIX}0.7.1 --locked baukit-cli\n",
            "cli/README.md": f"{INSTALL_PREFIX}0.7.1 --locked baukit-cli\n",
            "docs/platform/compatibility-matrix.md": "| Baukit | 0.7.1 |\n",
            "typescript/pnpm-workspace.yaml": "packages:\n  - 'packages/*'\n",
            "examples/unrelated/package.json": json.dumps(
                {
                    "name": "unrelated",
                    "private": True,
                    "packageManager": package_manager,
                }
            ),
            "examples/unrelated/pnpm-lock.yaml": "unrelated example must stay untouched\n",
            "examples/rust-app/Cargo.toml": (
                '[package]\nname = "rust-app"\nversion = "0.1.0"\nedition = "2021"\n'
                "[workspace]\n[dependencies]\n"
                'baukit-core = { path = "../../rust/crates/baukit-core" }\n'
            ),
            "examples/rust-app/src/lib.rs": "",
        }
        manifests = {
            "analytics-core": {"name": "@baukit/analytics-core", "version": "0.7.1"},
            "data-contracts": {"name": "@baukit/data-contracts", "version": "0.7.1"},
            "adapter": {
                "name": "@baukit/adapter",
                "version": "0.7.1",
                "peerDependencies": {"@baukit/data-contracts": "^0.7.1"},
            },
        }
        for name in ("integrations-client", "localization-core", "suite-client"):
            manifest = json.loads((ROOT / f"typescript/packages/{name}/package.json").read_text())
            manifests[name] = {"name": manifest["name"], "version": "0.7.1"}
            if name == "suite-client":
                peers = [
                    dependency
                    for dependency in manifest["peerDependencies"]
                    if dependency.startswith("@baukit/")
                ]
                manifests[name].update(
                    {
                        "peerDependencies": {dependency: "^0.7.1" for dependency in peers},
                        "devDependencies": {dependency: "workspace:*" for dependency in peers},
                    }
                )
        for name, manifest in manifests.items():
            manifest.update({"license": "MIT", "publishConfig": {"access": "public"}})
            files[f"typescript/packages/{name}/package.json"] = json.dumps(manifest, indent=2)
            files[f"typescript/packages/{name}/CHANGELOG.md"] = (
                f"# @baukit/{name}\n\n## Unreleased\n\n- Pending package fix.\n"
            )
        files["typescript/package.json"] = json.dumps(
            {
                "name": "release-test",
                "private": True,
                "packageManager": package_manager,
                "scripts": {"version-packages": "changeset version"},
                "devDependencies": {"@changesets/cli": changesets},
            }
        )
        config = json.loads((ROOT / "typescript/.changeset/config.json").read_text())
        config["fixed"] = [[manifest["name"] for manifest in manifests.values()]]
        files["typescript/.changeset/config.json"] = json.dumps(config)
        for example, prefix, group in (
            ("first", "../..", "dependencies"),
            ("nested/second", "../../..", "devDependencies"),
        ):
            files[f"examples/{example}/package.json"] = json.dumps(
                {
                    "name": example.replace("/", "-"),
                    "private": True,
                    "packageManager": package_manager,
                    group: {
                        "@baukit/adapter": f"file:{prefix}/typescript/packages/adapter",
                        "@baukit/data-contracts": (
                            f"file:{prefix}/typescript/packages/data-contracts"
                        ),
                    },
                }
            )
        for relative, contents in files.items():
            destination = root / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_text(contents)

    def run_command(
        self, root: Path, environment: dict[str, str], *command: str
    ) -> subprocess.CompletedProcess[str]:
        result = run_process(
            command, cwd=root, env=environment, capture_output=True, text=True, check=False
        )
        self.assertEqual(
            result.returncode, 0, f"{' '.join(command)}\n{result.stdout}{result.stderr}"
        )
        return result


if __name__ == "__main__":
    unittest.main()


class AggregateReleaseNotesTest(unittest.TestCase):
    def test_notes_include_the_deployment_changelogs(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            script = root / "scripts/aggregate-release-notes.sh"
            script.parent.mkdir(parents=True)
            shutil.copyfile(ROOT / "scripts/aggregate-release-notes.sh", script)
            for relative, note in {
                "deploy/chart/baukit-app/CHANGELOG.md": "Chart fix.",
                "deploy/platform/CHANGELOG.md": "Breaking: platform change.",
            }.items():
                path = root / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(f"## [Unreleased]\n\n## [0.7.1] - 2026-10-05\n\n- {note}\n")
            git = shutil.which("git")
            bash = shutil.which("bash")
            self.assertIsNotNone(git)
            self.assertIsNotNone(bash)
            identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"]
            for arguments in (
                ["init", "--quiet"],
                ["add", "."],
                [*identity, "commit", "--quiet", "-m", "release"],
                ["tag", "v0.7.0"],
                [*identity, "commit", "--quiet", "--allow-empty", "-m", "a later change"],
                ["tag", "v0.7.1"],
            ):
                run_process([git, *arguments], cwd=root, check=True)
            notes = run_process(
                [bash, str(script), "0.7.1"],
                cwd=root,
                check=True,
                capture_output=True,
                text=True,
            ).stdout
        self.assertIn("## Deployment\n\n### baukit-app\n\n- Chart fix.\n", notes)
        self.assertIn("### platform\n\n- Breaking: platform change.\n", notes)
        self.assertIn("https://github.com/PatrickKoss/baukit/compare/v0.7.0...v0.7.1\n", notes)
        self.assertNotIn("a later change", notes)
