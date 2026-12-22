import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from test_strict_gate_helpers import COUNT_STUBS, ROOT, gate_function
from test_strict_gate_webkit import table_line

STEPS = {
    "step_playwright": "web/e2e/tests/checkout.spec.ts",
    "step_mobile_unit": "mobile/src/cart.ts",
    "step_web_unit": "web/src/cart.ts",
}
NARROWED = {
    "step_playwright": "--only-changed=main",
    "step_mobile_unit": "--changedSince=main",
    "step_web_unit": "--changed main",
}
UNIT_STEPS = ("step_mobile_unit", "step_web_unit")
SCRIPT = (
    """set -eu
gate_mode=affected
gate_log_dir=$PWD/log
pnpm_package=pnpm
workers=1
webkit_critical_projects=webkit-desktop-critical
"""
    + COUNT_STUBS
    + """run_node_tests() { :; }
use_playwright_report() { playwright_report=report.json; }
critical_paths() { :; }
manifest_value() { echo 0; }
playwright_test() { echo "ran $*"; }
corepack() { echo "ran $*"; }
"""
    + "".join(map(gate_function, ("has_token", "changed_since_base", "deleted_since_base", *STEPS)))
    + '"$1"\n'
)


class AffectedTestSelectionTests(unittest.TestCase):
    """Jest, Vitest and Playwright find no test that depends on a deleted file. Jest and
    Playwright find none that depends on their own configuration either."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.git("init", "-q", "-b", "main")
        for path in (*STEPS.values(), "web/e2e/playwright.config.ts", "mobile/jest.config.cjs"):
            self.write(path)
        for folder in ("web", "mobile"):
            self.write(f"{folder}/README.md", "The app.\n")
            self.write(f"{folder}/src/user.ts", "a user of the cart\n")
        self.git("add", "-A")
        self.git("commit", "-qm", "base")
        self.git("checkout", "-qb", "branch")

    def git(self, *arguments):
        run_process(
            ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *arguments],
            cwd=self.root,
            check=True,
            capture_output=True,
        )

    def write(self, path, text="text\n"):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)

    def narrowed(self, step, tokens="web-e2e"):
        result = run_process(
            ["sh", "-c", SCRIPT, "gate", step],
            cwd=self.root,
            capture_output=True,
            text=True,
            check=False,
            env={
                "PATH": "/usr/bin:/bin",
                "BAUKIT_GATE_BASE": "main",
                "BAUKIT_GATE_TOKENS": tokens,
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("ran ", result.stdout)
        return NARROWED[step] in result.stdout or "--grep" in result.stdout

    def test_a_source_or_a_spec_selects_the_tests_that_depend_on_it(self):
        for step, source in STEPS.items():
            with self.subTest(step=step):
                self.write(source, "changed\n")
                self.assertTrue(self.narrowed(step))

    def test_a_changed_configuration_runs_every_test(self):
        cases = (
            ("step_playwright", "web/e2e/playwright.config.ts"),
            ("step_playwright", "web/e2e/new-fixtures.ts"),
            ("step_mobile_unit", "mobile/jest.config.cjs"),
            ("step_mobile_unit", "mobile/babel.config.js"),
            ("step_mobile_unit", "mobile/src/test/console.ts"),
            ("step_mobile_unit", "mobile/src/__mocks__/storage.ts"),
        )
        for step, path in cases:
            for commit in (False, True):
                with self.subTest(path=path, commit=commit):
                    self.write(path, "changed\n")
                    if commit:
                        self.git("add", "-A")
                        self.git("commit", "-qm", "change")
                    self.assertFalse(self.narrowed(step))
                    self.assertFalse(self.narrowed(step, tokens="playwright:@smoke"))
            self.git("reset", "-q", "--hard", "main")

    def test_a_deleted_or_moved_source_runs_every_unit_test(self):
        for step in UNIT_STEPS:
            source = STEPS[step]
            moved = source.replace("cart", "basket")
            for change in (("rm", "-q", source), ("mv", source, moved)):
                for commit in (False, True):
                    with self.subTest(step=step, change=change[0], commit=commit):
                        self.git(*change)
                        if commit:
                            self.git("commit", "-qm", "change")
                        self.assertFalse(self.narrowed(step))
                    self.git("reset", "-q", "--hard", "main")

    def test_a_deletion_that_no_unit_test_can_import_keeps_the_selection(self):
        for step in UNIT_STEPS:
            folder = STEPS[step].split("/", 1)[0]
            other = {"web": "mobile", "mobile": "web"}[folder]
            for path in (f"{folder}/README.md", f"{other}/src/user.ts"):
                with self.subTest(step=step, path=path):
                    self.git("rm", "-q", path)
                    self.assertTrue(self.narrowed(step))
                self.git("reset", "-q", "--hard", "main")

    def test_a_readme_beside_the_configuration_does_not(self):
        self.write("mobile/README.md", "changed\n")
        self.assertTrue(self.narrowed("step_mobile_unit"))


class RustPackageScopeTests(unittest.TestCase):
    def nextest_scopes(self, packages):
        stubs = "".join(
            f"{name}() {{ :; }}\n"
            for name in ("use_nextest_report", "start_test_postgres", "start_test_redis")
        )
        script = (
            "set -eu\ngate_mode=affected nextest_config=n nextest_report=r\n"
            f'manifest_value() {{ echo 8; }}\ncargo() {{ echo "$*"; }}\n{COUNT_STUBS}{stubs}'
            f"{gate_function('step_rust_tests')}step_rust_tests"
        )
        result = run_process(
            ["sh", "-c", script],
            capture_output=True,
            text=True,
            check=False,
            env={"PATH": "/usr/bin:/bin", **packages},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        return [
            line.split("Cargo.toml ")[1].split(" --all-targets")[0]
            for line in result.stdout.splitlines()
        ]

    def test_a_scope_without_crate_names_tests_the_workspace(self):
        for packages in ("all", "none", None):
            with self.subTest(packages=packages):
                env = {} if packages is None else {"BAUKIT_GATE_RUST_PACKAGES": packages}
                self.assertEqual(self.nextest_scopes(env), ["--workspace"] * 2)

    def test_crate_names_test_those_crates(self):
        self.assertEqual(
            self.nextest_scopes({"BAUKIT_GATE_RUST_PACKAGES": "shop-api shop-worker"}),
            ["--package shop-api --package shop-worker"] * 2,
        )


class StepInputTests(unittest.TestCase):
    """The shipped tokens send a file to every step that reads it."""

    def tokens(self, step):
        name, lane, _, _, tokens = table_line(step).split()
        return {name, lane, *tokens.split(",")}

    def test_files_under_e2e_reach_the_steps_that_read_them(self):
        products = (ROOT / "cli/tests/snapshots/strict.bodies").read_text()
        self.assertIn('"web/e2e/**" = ["web-e2e"]', products)
        for step in ("web-build", "web-unit", "playwright", "webkit-repeats"):
            with self.subTest(step=step):
                self.assertIn("web-e2e", self.tokens(step))


if __name__ == "__main__":
    unittest.main()
