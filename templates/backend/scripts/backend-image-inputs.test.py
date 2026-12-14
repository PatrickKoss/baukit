#!/usr/bin/env python3
"""Runs backend-image-inputs.py in a scratch repository."""

import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPTS = Path(__file__).resolve().parent
COPIED = ["backend-image-inputs.py", "process_runner.py"]
LIMITS = "backend/crates/domain/src/limits.rs"
FILES = {
    "limits.json": "{}\n",
    "unrelated.json": "{}\n",
    "backend/Dockerfile": "FROM scratch\n",
    "backend/Cargo.lock": "version = 4\n",
    "backend/crates/domain/Cargo.toml": "[package]\n",
    "backend/crates/domain/corpus.txt": "a\n",
    "backend/crates/domain/logo.png": "png\n",
    "backend/crates/domain/tests/golden.json": "{}\n",
    "backend/crates/domain/tests/golden.rs": 'const G: &str = include_str!("golden.json");\n',
    "backend/crates/domain/src/lib.rs": "pub mod limits;\n",
    LIMITS: (
        "const LIMITS: &str = include_str!(\n"
        '    "../../../../limits.json"\n'
        ");\n"
        'const LOGO: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/logo.png"));\n'
    ),
}


class BackendImageInputsTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        for relative, text in FILES.items():
            self.write(relative, text)
        (self.root / "scripts").mkdir()
        for name in COPIED:
            shutil.copy2(SCRIPTS / name, self.root / "scripts" / name)
        self.git("init", "--quiet", "--initial-branch=main")
        self.commit("base")
        self.write("README.md", "# Second commit\n")
        self.commit("second")

    def write(self, relative: str, text: str) -> None:
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def git(self, *arguments: str) -> None:
        identity = ["-c", "user.name=test", "-c", "user.email=test@example.invalid"]
        subprocess.run(
            ["git", *identity, *arguments], cwd=self.root, check=True, capture_output=True
        )

    def commit(self, message: str) -> None:
        self.git("add", ".")
        self.git("commit", "--quiet", "-m", message)

    def changed(self, base: str = "HEAD") -> list[str]:
        return subprocess.run(
            [sys.executable, "scripts/backend-image-inputs.py", "--base", base],
            cwd=self.root,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.splitlines()

    def test_files_outside_the_image_build_print_nothing(self) -> None:
        self.assertEqual(self.changed(), [])
        self.write("unrelated.json", "{1}\n")
        self.write("backend/crates/domain/src/lib.rs", "pub mod limits;\npub fn added() {}\n")
        self.write("backend/crates/domain/tests/golden.json", "{1}\n")
        self.assertEqual(self.changed(), [])

    def test_the_dockerfile_and_the_lockfile_are_inputs(self) -> None:
        self.write("backend/Dockerfile", "FROM scratch AS api\n")
        self.write("backend/Cargo.lock", "version = 5\n")
        self.commit("change both")
        self.assertEqual(self.changed("HEAD^"), ["backend/Cargo.lock", "backend/Dockerfile"])
        self.assertEqual(self.changed("HEAD"), [])

    def test_an_included_file_is_an_input_wherever_it_lies(self) -> None:
        self.write("limits.json", '{"changed": 1}\n')
        self.write("backend/crates/domain/logo.png", "other\n")
        self.assertEqual(self.changed(), ["backend/crates/domain/logo.png", "limits.json"])

    def test_a_new_include_of_an_unchanged_file_is_an_input(self) -> None:
        self.write(LIMITS, FILES[LIMITS] + 'const U: &str = include_str!("../corpus.txt");\n')
        self.assertEqual(self.changed(), ["backend/crates/domain/corpus.txt"])

    def test_every_include_of_one_expression_is_an_input(self) -> None:
        source = "backend/crates/domain/src/pair.rs"
        self.write(
            source,
            'const P: [&str; 2] = [include_str!("../corpus.txt"), include_str!("lib.rs")];\n',
        )
        self.assertEqual(
            self.changed(),
            ["backend/crates/domain/corpus.txt", "backend/crates/domain/src/lib.rs"],
        )

    def test_a_new_source_file_counts_before_it_is_tracked(self) -> None:
        source = "backend/crates/domain/src/new.rs"
        self.write(source, 'const U: &str = include_str!(r"../../../../unrelated.json");\n')
        self.assertEqual(self.changed(), ["unrelated.json"])

    def test_a_changed_source_with_an_include_it_cannot_read_is_an_input(self) -> None:
        source = "backend/crates/domain/src/generated.rs"
        text = 'const G: &str = include_str!(concat!(env!("OUT_DIR"), "/g.txt"));\n'
        self.write(source, text)
        self.commit("add generated")
        self.assertEqual(self.changed(), [])
        self.write(source, text + "// changed\n")
        self.assertEqual(self.changed(), [source])


if __name__ == "__main__":
    unittest.main()
