import importlib.util
import os
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("release_diff", ROOT / "scripts/release_diff.py")
release_diff = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = release_diff
SPEC.loader.exec_module(release_diff)

ENVELOPE = next(f for f in release_diff.FORMATS if f.family == "events")

PREVIOUS_CHANGELOG = """# Changelog

## [Unreleased]

## [0.43.0]

- Breaking: the event envelope dropped `legacyId`.
"""


class PreviousTagTests(unittest.TestCase):
    def test_picks_the_highest_version_not_the_last_in_lexical_order(self):
        tags = ["v0.9.0", "v0.10.2", "v0.10.10", "baukit-v0.11.0", "v0.10.11-rc.1"]
        self.assertEqual(release_diff.newest_release(tags), "v0.10.10")

    def test_no_release_tag_gives_none(self):
        self.assertIsNone(release_diff.newest_release(["nightly", "baukit-v1.0.0"]))


class SnapshotCommitTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.fixture = self.root / "fixture.json"
        self.fixture.write_text("old\n", encoding="utf-8")
        self.git("init", "--quiet")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.invalid")
        self.git("add", ".")
        self.git("commit", "--quiet", "--message", "first")
        os.utime(self.fixture, (1, 1))

    def git(self, *arguments):
        return release_diff.git(*arguments, cwd=self.root).strip()

    def test_a_file_with_only_a_new_time_leaves_the_head_commit(self):
        self.assertEqual(release_diff.snapshot_commit(self.root), self.git("rev-parse", "HEAD"))

    def test_a_changed_file_is_in_the_snapshot_while_another_step_locks_the_index(self):
        self.fixture.write_text("new\n", encoding="utf-8")
        (self.root / ".git/index.lock").touch()
        commit = release_diff.snapshot_commit(self.root)
        self.assertEqual(self.git("show", f"{commit}:fixture.json"), "new")


class BreakingAnnouncementTests(unittest.TestCase):
    def test_a_new_breaking_line_naming_the_format_announces_it(self):
        current = PREVIOUS_CHANGELOG.replace(
            "## [Unreleased]\n",
            "## [Unreleased]\n\n- Breaking: the Event Envelope renames `sourceApp`.\n",
        )
        lines = release_diff.added_breaking_lines(PREVIOUS_CHANGELOG, current)
        self.assertTrue(release_diff.announces(ENVELOPE, lines))

    def test_a_breaking_line_counts_with_a_bold_label(self):
        for label in ("**Breaking:**", "**Breaking**:"):
            with self.subTest(label=label):
                current = PREVIOUS_CHANGELOG + f"- {label} the event envelope is new.\n"
                lines = release_diff.added_breaking_lines(PREVIOUS_CHANGELOG, current)
                self.assertTrue(release_diff.announces(ENVELOPE, lines))

    def test_a_breaking_line_from_an_earlier_release_does_not_count(self):
        lines = release_diff.added_breaking_lines(PREVIOUS_CHANGELOG, PREVIOUS_CHANGELOG)
        self.assertFalse(release_diff.announces(ENVELOPE, lines))

    def test_a_breaking_line_about_another_format_does_not_count(self):
        current = PREVIOUS_CHANGELOG + "- Breaking: the HLC vectors gain a field.\n"
        lines = release_diff.added_breaking_lines(PREVIOUS_CHANGELOG, current)
        self.assertFalse(release_diff.announces(ENVELOPE, lines))

    def test_a_plain_line_naming_the_format_does_not_count(self):
        current = PREVIOUS_CHANGELOG + "- The event envelope accepts `traceparent`.\n"
        lines = release_diff.added_breaking_lines(PREVIOUS_CHANGELOG, current)
        self.assertFalse(release_diff.announces(ENVELOPE, lines))

    def test_owners_are_the_changelogs_of_every_decoder(self):
        self.assertEqual(
            ENVELOPE.owner_changelogs(),
            ["rust/crates/baukit-events/CHANGELOG.md", "typescript/packages/events/CHANGELOG.md"],
        )


class OutcomeTests(unittest.TestCase):
    def test_counts_passed_tests_over_every_cargo_binary(self):
        output = "\n".join(f"test result: ok. {count} passed; 0 failed" for count in (3, 0, 4))
        self.assertEqual(release_diff.passed_count(output, release_diff.CARGO_RESULT), 7)

    def test_counts_vitest_passes(self):
        output = " Test Files  1 passed (1)\n      Tests  89 passed (89)\n"
        self.assertEqual(release_diff.passed_count(output, release_diff.VITEST_RESULT), 89)

    def test_a_filter_that_matched_nothing_fails(self):
        result = release_diff.outcome("previous", "cargo test", 0, 0)
        self.assertFalse(result.passed)
        self.assertEqual(result.detail, "ran no tests")

    def test_a_failing_command_fails(self):
        self.assertFalse(release_diff.outcome("current", "vitest", 1, 5).passed)


class TreeDiffTests(unittest.TestCase):
    def test_reports_added_removed_and_changed_files(self):
        with tempfile.TemporaryDirectory() as directory:
            previous, current = Path(directory, "previous"), Path(directory, "current")
            for tree in (previous, current):
                (tree / "backend").mkdir(parents=True)
                (tree / "backend/same.rs").write_text("same")
            (previous / "backend/main.rs").write_text("old")
            (current / "backend/main.rs").write_text("new")
            (previous / "gone.md").write_text("x")
            (current / "web").mkdir()
            (current / "web/new.ts").write_text("x")
            changes = release_diff.tree_changes(
                release_diff.file_digests(previous, "previous"),
                release_diff.file_digests(current, "current"),
            )
        self.assertEqual(
            changes,
            {"Added": ["web/new.ts"], "Removed": ["gone.md"], "Changed": ["backend/main.rs"]},
        )

    def test_the_path_of_a_sides_own_checkout_is_no_change(self):
        digests = []
        with tempfile.TemporaryDirectory() as directory:
            for side in release_diff.SIDES:
                tree = Path(directory) / side
                tree.mkdir()
                (tree / "Cargo.toml").write_text(f'path = "/work/{side}/rust/crates/baukit-core"')
                (tree / "package.json").write_text(f'"file:../../{side}/typescript/packages/csp"')
                digests.append(release_diff.file_digests(tree, side))
        self.assertEqual(digests[0], digests[1])

    def test_the_report_flags_only_unannounced_breaks(self):
        broken = release_diff.FormatResult(
            ENVELOPE, [release_diff.CheckResult("previous", "cargo", False, "exit 101")]
        )
        report = release_diff.format_report("v0.1.0", [broken], ["HLC"], None)
        self.assertIn("UNANNOUNCED BREAK", report)
        broken.announced = True
        self.assertNotIn("UNANNOUNCED", release_diff.format_report("v0.1.0", [broken], [], None))


class FormatTableTests(unittest.TestCase):
    def test_every_check_points_at_a_file_that_exists(self):
        for wire_format in release_diff.FORMATS:
            self.assertTrue((ROOT / "fixtures" / wire_format.family).is_dir(), wire_format.family)
            for check in wire_format.rust:
                self.assertTrue((ROOT / check.source).is_file(), check.source)
            for check in wire_format.ts:
                path = ROOT / "typescript/packages" / check.package / check.test_file
                self.assertTrue(path.is_file(), path)

    def test_a_skipped_test_exists_and_reaches_cargo(self):
        check = release_diff.rust_unit("crate", "tests", "lib.rs", skip=("checksums",))
        self.assertEqual(check.args, ("--lib", "--", "tests", "--skip", "tests::checksums"))
        for wire_format in release_diff.FORMATS:
            for check in wire_format.rust:
                source = (ROOT / check.source).read_text()
                for option, name in zip(check.args, check.args[1:], strict=False):
                    if option == "--skip":
                        self.assertIn(f"fn {name.rsplit('::', 1)[-1]}()", source)

    def test_consolidated_rust_test_targets_route_through_integration_binary(self):
        side = release_diff.Side("current", ROOT, ROOT / "rust/target", ROOT / "log", {})
        check = release_diff.rust_test("baukit-suite", "compose")
        self.assertEqual(side.rust_args(check), ("--test", "integration", "--", "compose::"))
        with tempfile.TemporaryDirectory() as directory:
            legacy = Path(directory)
            crate_dir = legacy / "rust/crates/baukit-suite"
            (crate_dir / "tests").mkdir(parents=True)
            (crate_dir / "Cargo.toml").write_text('[package]\nname = "baukit-suite"\n')
            (crate_dir / "tests/compose.rs").write_text("")
            legacy_side = release_diff.Side(
                "previous", legacy, legacy / "target", legacy / "log", {}
            )
            self.assertEqual(legacy_side.rust_args(check), ("--test", "compose"))


if __name__ == "__main__":
    unittest.main()
