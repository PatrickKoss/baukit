import os
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

SCRIPT = Path(__file__).resolve().parent / "fixture-cargo.sh"


class FixtureBuildDirTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        (self.root / "scripts").mkdir()
        shutil.copy(SCRIPT, self.root / "scripts/fixture-cargo.sh")
        (self.root / "rust").mkdir()
        self.lock = self.root / "rust/Cargo.lock"
        self.lock.write_text("version = 4\n")
        self.build = self.root / ".generated-fixture/target/flavors"
        self.compiled = self.build / "debug/deps/libdependency.rlib"

    def prepare(self):
        run_process(
            ["bash", "-c", ". scripts/fixture-cargo.sh && prepare_fixture_build_dir"],
            cwd=self.root,
            check=True,
            capture_output=True,
        )

    def compile_dependency(self):
        self.compiled.parent.mkdir(parents=True, exist_ok=True)
        self.compiled.write_text("compiled")

    def test_keeps_compiled_dependencies_while_inputs_match(self):
        self.prepare()
        self.compile_dependency()
        self.prepare()
        self.assertTrue(self.compiled.exists())

    def test_clears_compiled_dependencies_when_the_lockfile_changes(self):
        self.prepare()
        self.compile_dependency()
        self.lock.write_text("version = 4\n# changed\n")
        self.prepare()
        self.assertFalse(self.compiled.exists())
        self.assertTrue((self.build / ".stamp").exists())

    def test_fixture_cargo_points_cargo_at_the_shared_build_dir(self):
        output = run_process(
            [
                "bash",
                "-c",
                '. scripts/fixture-cargo.sh && cargo() { echo "$CARGO_BUILD_BUILD_DIR"; } '
                "&& fixture_cargo build",
            ],
            cwd=self.root,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
        self.assertEqual(output, str(self.build.resolve()))

    def test_each_build_name_gets_its_own_build_dir(self):
        output = run_process(
            [
                "bash",
                "-c",
                '. scripts/fixture-cargo.sh && cargo() { echo "$CARGO_BUILD_BUILD_DIR"; } '
                "&& fixture_cargo build",
            ],
            cwd=self.root,
            env={**os.environ, "BAUKIT_FIXTURE_BUILD_NAME": "fixture-2"},
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
        self.assertEqual(output, str((self.root / ".generated-fixture/target/fixture-2").resolve()))


if __name__ == "__main__":
    unittest.main()
