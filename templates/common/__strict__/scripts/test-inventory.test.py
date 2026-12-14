#!/usr/bin/env python3

import importlib.util
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("test-inventory.py").resolve()
sys.path.insert(0, str(SCRIPT.parent))
SPEC = importlib.util.spec_from_file_location("test_inventory", SCRIPT)
inventory = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = inventory
SPEC.loader.exec_module(inventory)

GATE = """#!/bin/sh
step_unit() {
  # python3 commented.test.py
  python3 scripts/a.test.py
  run_suite web
}
run_suite() {
  node --test scripts/b.test.mjs \\
    scripts/c.test.mjs
}
step_rust_tests() {
  cargo nextest run --manifest-path backend/Cargo.toml --workspace --run-ignored all
}
[ "$1" = --list-steps ] && printf 'unit fast - always -\\nrust-tests backend - always -\\n'
"""
CONFIG = """
gate = ["scripts/quality-gate.sh"]
[[run]]
step = "unit"
files = ["scripts/*.test.{py,mjs}"]
evidence = ["scripts/{name}"]
"""
RUST_CONFIG = """
[[rust]]
step = "rust-tests"
manifest = "backend/Cargo.toml"
evidence = ["--manifest-path {manifest} --workspace"]
"""
TEST = "#[test]\nfn works() {}\n"


class InventoryTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.write("scripts/quality-gate.sh", GATE)
        self.write("scripts/test-inventory.toml", CONFIG)

    def write(self, path: str, text: str = "") -> None:
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding="utf-8")

    def write_rust(self, package: str = "", config: str = "") -> None:
        self.write("scripts/test-inventory.toml", CONFIG + RUST_CONFIG + config)
        self.write("backend/Cargo.toml", '[workspace]\nmembers = ["crates/*"]\n')
        self.write("backend/crates/one/Cargo.toml", f'[package]\nname = "one"\n{package}')
        self.write("backend/crates/one/src/lib.rs", "mod inner;\n")

    def run_inventory(self, *arguments: str) -> subprocess.CompletedProcess:
        environment = os.environ | {"BAUKIT_GATE_COUNTS": str(self.root / "counts")}
        return subprocess.run(
            [sys.executable, str(SCRIPT), *arguments],
            cwd=self.root,
            env=environment,
            capture_output=True,
            text=True,
            check=False,
        )

    def assert_orphan(self, path: str, reason: str) -> None:
        result = self.run_inventory()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(f"orphan {path}: {reason}", result.stderr)

    def assert_clean(self) -> None:
        result = self.run_inventory()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_lists_the_step_of_every_test_file_and_counts_them(self) -> None:
        self.write("scripts/a.test.py")
        self.write("scripts/c.test.mjs")
        result = self.run_inventory("--list")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("scripts/a.test.py unit\nscripts/c.test.mjs unit\n", result.stdout)
        self.assertEqual((self.root / "counts").read_text(), "checked 2 test files\n")

    def test_a_test_file_that_only_a_comment_names_is_an_orphan(self) -> None:
        self.write("scripts/commented.test.py")
        self.assert_orphan(
            "scripts/commented.test.py", "step `unit` does not contain `scripts/commented.test.py`"
        )

    def test_a_glob_that_the_runner_only_excludes_is_no_evidence(self) -> None:
        glob = "'src/**/*.test.ts'"
        self.write(
            "scripts/test-inventory.local.toml",
            '[[run]]\nstep = "unit"\nfiles = ["src/*.test.ts"]\n[[run.evidence]]\n'
            f'file = "vitest.config.ts"\nwithin = "include"\ntext = "{glob}"\n',
        )
        self.write("src/a.test.ts")
        self.write("vitest.config.ts", f"include: [\n  'csp/*.ts',\n  {glob},\n],")
        self.assert_clean()
        self.write("vitest.config.ts", f"include: ['csp/*.ts'],\nexclude: [{glob}],")
        self.assert_orphan("src/a.test.ts", "`include` in vitest.config.ts does not contain")

    def test_a_test_file_without_an_entry_is_an_orphan(self) -> None:
        for name in (
            "web/a.spec.ts",
            "scripts/a.browser.mjs",
            "tools/a-conformance.mjs",
            "tools/test_a.py",
            "deploy/a.test.yml",
            "ops/kyverno-test.yaml",
        ):
            with self.subTest(name):
                self.write(name)
                self.assert_orphan(name, "no entry names a step for it")
                (self.root / name).unlink()

    def test_a_step_that_the_gate_lacks_runs_nothing(self) -> None:
        self.write("scripts/a.test.py")
        self.write("scripts/test-inventory.toml", CONFIG.replace('"unit"', '"units"'))
        self.assert_orphan("scripts/a.test.py", "the gate has no step `units`")

    def test_the_product_config_adds_entries(self) -> None:
        self.write("web/a.spec.ts")
        self.write(
            "scripts/test-inventory.local.toml",
            '[[not_run]]\nfiles = ["web/*.spec.ts"]\nreason = "needs a device"\n',
        )
        self.assert_clean()
        self.assertIn("skipped 1 needs a device", (self.root / "counts").read_text())

    def test_an_optional_not_run_entry_passes_without_its_files_and_when_a_step_runs_them(
        self,
    ) -> None:
        entry = '[[not_run]]\nfiles = ["scripts/a.test.py"]\nreason = "old"\noptional = true\n'
        self.write("scripts/test-inventory.local.toml", entry)
        self.assert_clean()
        self.write("scripts/a.test.py")
        self.assert_clean()

    def test_a_not_run_entry_for_a_test_that_runs_or_is_gone_fails(self) -> None:
        self.write("scripts/a.test.py")
        for files in ("scripts/a.test.py", "scripts/gone.test.py"):
            with self.subTest(files):
                self.write(
                    "scripts/test-inventory.local.toml",
                    f'[[not_run]]\nfiles = ["{files}"]\nreason = "old"\n',
                )
                result = self.run_inventory()
                self.assertEqual(result.returncode, 1)
                self.assertIn("matches no test file that a step leaves out", result.stderr)

    def test_an_unknown_key_is_a_config_error(self) -> None:
        self.write("scripts/test-inventory.local.toml", '[[runs]]\nstep = "unit"\n')
        result = self.run_inventory()
        self.assertEqual(result.returncode, 2)
        self.assertIn("unknown keys runs", result.stderr)

    def test_a_gate_that_cannot_list_its_steps_is_a_config_error(self) -> None:
        self.write("scripts/quality-gate.sh", "echo broken >&2\nexit 1\n")
        result = self.run_inventory()
        self.assertEqual(result.returncode, 2)
        self.assertIn("--list-steps failed:\nbroken", result.stderr)

    def test_rust_tests_in_targets_and_modules_run(self) -> None:
        self.write_rust()
        self.write("backend/crates/one/src/inner.rs", TEST)
        self.write("backend/crates/one/tests/api.rs", f"mod support;\n{TEST}")
        self.write("backend/crates/one/tests/support/mod.rs", TEST)
        self.assert_clean()

    def test_a_target_outside_its_package_runs_with_its_modules(self) -> None:
        self.write_rust('[[test]]\nname = "api"\npath = "../../tests/api/main.rs"\n')
        self.write("backend/tests/api/main.rs", "mod routes;\n")
        self.write("backend/tests/api/routes.rs", TEST)
        self.assert_clean()
        self.write("backend/tests/api/lost.rs", TEST)
        self.assert_orphan(
            "backend/tests/api/lost.rs", "no [[rust]] workspace contains its package"
        )

    def test_a_required_feature_that_no_step_turns_on_is_an_orphan(self) -> None:
        target = '[features]\nslow = []\n[[test]]\nname = "slow"\nrequired-features = ["slow"]\n'
        self.write_rust(target)
        self.write("backend/crates/one/tests/slow.rs", TEST)
        self.assert_orphan(
            "backend/crates/one/tests/slow.rs", "the run leaves off its required feature `slow`"
        )
        self.write_rust(target.replace("slow = []", 'default = ["slow"]\nslow = []'))
        self.assert_clean()

    def test_a_file_behind_a_feature_that_is_off_is_an_orphan(self) -> None:
        self.write_rust("[features]\ntrace = []\n")
        self.write(
            "backend/crates/one/tests/trace.rs", f'#![cfg(all(test, feature = "trace"))]\n{TEST}'
        )
        self.assert_orphan("backend/crates/one/tests/trace.rs", "the run leaves `cfg(all(test")

    def test_a_second_run_of_the_same_workspace_counts(self) -> None:
        path = "backend/crates/one/tests/trace.rs"
        self.write_rust("[features]\ntrace = []\n")
        self.write(path, f'#![cfg(feature = "trace")]\n{TEST}')
        self.assert_orphan(path, 'the run leaves `cfg(feature = "trace")` off')
        self.write_rust("[features]\ntrace = []\n", config=f'{RUST_CONFIG}features = "all"\n')
        self.assert_clean()

    def test_a_module_of_another_workspace_runs_where_a_target_includes_it(self) -> None:
        tools = RUST_CONFIG.replace("backend/Cargo.toml", "tools/Cargo.toml").replace(
            "--manifest-path {manifest} --workspace", "cargo nextest run"
        )
        self.write_rust(config=tools)
        self.write("tools/Cargo.toml", '[package]\nname = "tools"\n')
        self.write(
            "tools/tests/api.rs",
            '#[path = "../../backend/crates/one/fixtures/rows.rs"]\nmod rows;\n',
        )
        self.write("backend/crates/one/fixtures/rows.rs", TEST)
        self.assert_clean()

    def test_a_run_with_all_features_leaves_off_the_undeclared_ones(self) -> None:
        self.write_rust("[features]\ntrace = []\n", config='features = "all"\n')
        path = "backend/crates/one/tests/trace.rs"
        self.write(path, f'#![cfg(feature = "trace")]\n{TEST}')
        self.assert_clean()
        self.write(path, f'#![cfg(feature = "traces")]\n{TEST}')
        self.assert_orphan(path, 'the run leaves `cfg(feature = "traces")` off')

    def test_ignored_tests_need_a_runner(self) -> None:
        self.write_rust()
        path = "backend/crates/one/tests/api.rs"
        self.write(path, '#[test]\n#[ignore = "needs Docker"]\nfn works() {}\n')
        self.assert_orphan(path, "step `rust-tests` does not run its `#[ignore]` tests")
        self.write_rust(config='ignored = ["--run-ignored all"]\n')
        self.assert_clean()

    def test_a_rust_file_that_nothing_compiles_is_an_orphan(self) -> None:
        self.write_rust()
        self.write("backend/crates/one/src/forgotten.rs", TEST)
        self.assert_orphan(
            "backend/crates/one/src/forgotten.rs", "no Cargo target and no `mod` line includes it"
        )

    def test_a_package_outside_every_workspace_is_an_orphan(self) -> None:
        self.write_rust()
        self.write("tools/bench/Cargo.toml", '[package]\nname = "bench"\n')
        self.write("tools/bench/src/lib.rs", TEST)
        self.assert_orphan("tools/bench/src/lib.rs", "no [[rust]] workspace contains its package")


if __name__ == "__main__":
    unittest.main()
