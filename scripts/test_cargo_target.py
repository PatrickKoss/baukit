import tempfile
import unittest
from pathlib import Path

from cargo_target import create_target_dir
from process_runner import run_process

MANIFEST = '[package]\nname = "consumer"\nversion = "0.0.0"\nedition = "2024"\n[workspace]\n'


class CargoTargetTests(unittest.TestCase):
    def clean(self, workspace: Path) -> str:
        result = run_process(
            [
                "cargo",
                "clean",
                "--offline",
                "--manifest-path",
                str(workspace / "Cargo.toml"),
                "--target-dir",
                str(workspace / "target"),
                "-p",
                "consumer",
            ],
            capture_output=True,
            text=True,
        )
        return result.stderr if result.returncode else ""

    def test_cargo_cleans_a_target_dir_that_a_subfolder_build_created(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory)
            (workspace / "Cargo.toml").write_text(MANIFEST)
            (workspace / "src").mkdir()
            (workspace / "src/lib.rs").write_text("")
            (workspace / "target/vectors").mkdir(parents=True)
            self.assertIn("CACHEDIR.TAG", self.clean(workspace))

            create_target_dir(workspace / "target")

            self.assertEqual(self.clean(workspace), "")

    def test_suite_features_tags_the_target_dir_before_it_cleans(self) -> None:
        script = Path(__file__).with_name("check-suite-features.sh").read_text()
        tagged = script.index('cargo_target.py "$repo_root/rust/target"')
        self.assertLess(tagged, script.index("cargo clippy"))


if __name__ == "__main__":
    unittest.main()
