import os
import shutil
import stat
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from process_runner import run_process
from test_ci_gate import GATE_SCRIPT

FAKE_WRAPPER = """#!/bin/sh
touch "$(dirname "$0")/{name}.used"
exec "$@"
"""
ROOT = GATE_SCRIPT.parents[1]
GATE_HELPERS = (
    "scripts/ci-gate.toml",
    "templates/common/__strict__/scripts/gate_counts.py",
    "templates/common/scripts/process_runner.py",
    "templates/common/scripts/step_count.py",
)
GATE_VARIABLES = (
    "RUSTC_WRAPPER",
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "BAUKIT_GATE_LOG_DIR",
)


class RustcWrapperTests(unittest.TestCase):
    """Runs the gate's rust-check step on a one-file crate under a cargo config naming kache."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        (self.root / "scripts").mkdir()
        shutil.copy(GATE_SCRIPT, self.root / "scripts/ci-gate.sh")
        for helper in GATE_HELPERS:
            (self.root / helper).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / helper, self.root / helper)
        crate = self.root / "rust"
        (crate / "src").mkdir(parents=True)
        (crate / "Cargo.toml").write_text(
            '[package]\nname = "wrapper-probe"\nversion = "0.1.0"\nedition = "2021"\n'
        )
        (crate / "src/lib.rs").write_text("//! Probe.\npub fn probe() {}\n")
        self.bin = self.root / "bin"
        self.bin.mkdir()
        for name in ("sccache", "kache"):
            self.write_wrapper(name)
        (self.root / ".cargo").mkdir()
        (self.root / ".cargo/config.toml").write_text(
            f'[build]\nrustc-wrapper = "{self.bin / "kache"}"\n'
        )

    def write_wrapper(self, name):
        wrapper = self.bin / name
        wrapper.write_text(FAKE_WRAPPER.format(name=name))
        wrapper.chmod(0o755)

    def run_step(self, step, wrapper=None):
        environment = {k: v for k, v in os.environ.items() if k not in GATE_VARIABLES}
        if wrapper is not None:
            environment["RUSTC_WRAPPER"] = wrapper
        environment["PATH"] = f"{self.bin}{os.pathsep}{environment.get('PATH', '')}"
        return run_process(
            ["sh", "scripts/ci-gate.sh", "--step", step],
            capture_output=True,
            text=True,
            cwd=self.root,
            env=environment,
            timeout=600,
        )

    def test_step_builds_with_the_named_wrapper_over_the_cargo_config_wrapper(self):
        result = self.run_step("rust-check", wrapper="sccache")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.bin / "sccache.used").exists())
        self.assertFalse((self.bin / "kache.used").exists())

    def test_an_unset_wrapper_builds_without_one_even_with_sccache_on_path(self):
        result = self.run_step("rust-check")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.bin / "sccache.used").exists())
        self.assertFalse((self.bin / "kache.used").exists())

    def test_the_step_leaves_the_log_directory_of_a_surrounding_gate_alone(self):
        outer = self.root / "outer"
        outer.mkdir()
        with mock.patch.dict(os.environ, BAUKIT_GATE_LOG_DIR=str(outer)):
            result = self.run_step("rust-check")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(list(outer.iterdir()), [])
        self.assertTrue((self.root / ".ci-gate/counts/rust-check").exists())

    def test_read_only_target_files_fail_the_step_before_cargo_runs(self):
        stale = self.root / "rust/target/debug/deps/libprobe.rmeta"
        stale.parent.mkdir(parents=True)
        stale.write_text("")
        stale.chmod(stat.S_IRUSR)
        result = self.run_step("rust-check", wrapper="sccache")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("rust/target holds read-only build outputs", result.stderr)
        self.assertIn("rm -rf rust/target", result.stderr)
        self.assertFalse((self.bin / "sccache.used").exists())

    def test_kache_builds_over_its_own_read_only_target_files(self):
        stale = self.root / "rust/target/debug/.kache-probe"
        stale.parent.mkdir(parents=True)
        stale.write_text("")
        stale.chmod(stat.S_IRUSR)
        result = self.run_step("rust-check", wrapper=str(self.bin / "kache"))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.bin / "kache.used").exists())

    def test_sccache_then_unwrapped_step_shares_target_without_read_only_files(self):
        first = self.run_step("rust-check", wrapper="sccache")
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertTrue((self.bin / "sccache.used").exists())
        second = self.run_step("rust-check", wrapper="")
        self.assertEqual(second.returncode, 0, second.stderr)


if __name__ == "__main__":
    unittest.main()
