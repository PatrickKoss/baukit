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


class ScratchRepository(unittest.TestCase):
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

    def run_base(self, base: str = "HEAD") -> subprocess.CompletedProcess:
        return subprocess.run(
            [sys.executable, "-B", "scripts/backend-image-inputs.py", "--base", base],
            cwd=self.root,
            check=True,
            capture_output=True,
            text=True,
        )

    def changed(self, base: str = "HEAD") -> list[str]:
        return self.run_base(base).stdout.splitlines()


class ChangedInputsTest(ScratchRepository):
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

    def test_a_copied_file_outside_the_backend_and_the_ignore_files_are_inputs(self) -> None:
        self.write("backend/Dockerfile", "FROM scratch\nCOPY backend/ /w/\nCOPY fixtures /f/\n")
        self.write("fixtures/a/catalog.json", "{}\n")
        self.commit("copy fixtures")
        self.assertEqual(self.changed(), [])
        self.write("fixtures/a/catalog.json", "{1}\n")
        self.write(".dockerignore", "target\n")
        self.write("backend/image-smoke.env", "A=1\n")
        self.write("backend/crates/domain/src/lib.rs", "pub mod limits; // changed\n")
        self.assertEqual(
            self.changed(),
            [".dockerignore", "backend/image-smoke.env", "fixtures/a/catalog.json"],
        )

    def test_every_change_outside_the_backend_counts_when_a_copy_is_unreadable(self) -> None:
        self.write("backend/Dockerfile", "FROM scratch\nARG FROM_HERE\nCOPY $FROM_HERE /f/\n")
        self.commit("copy a variable")
        self.write("unrelated.json", "{1}\n")
        self.assertEqual(self.changed(), ["unrelated.json"])

    def test_a_copy_that_git_does_not_track_is_named_as_not_checked(self) -> None:
        self.write(".gitignore", ".build/\n")
        self.write(
            "backend/Dockerfile", "FROM scratch\nCOPY limits.json /l/\nCOPY .build/inventory /i/\n"
        )
        self.commit("copy a generated folder")
        self.write(".build/inventory/a.json", "{}\n")
        result = self.run_base()
        self.assertEqual(result.stdout, "")
        self.assertIn(".build/inventory", result.stderr)
        self.assertIn("not checked", result.stderr)
        self.assertNotIn("limits.json", result.stderr)

    def test_a_copied_file_that_is_not_added_yet_is_a_checked_input(self) -> None:
        self.write("backend/Dockerfile", "FROM scratch\nCOPY fixtures /f/\n")
        self.commit("copy fixtures")
        self.write("fixtures/a.json", "{}\n")
        result = self.run_base()
        self.assertEqual((result.stdout, result.stderr), ("fixtures/a.json\n", ""))


GENERATED = """\
ARG RUST_IMAGE=rust:1
FROM ${RUST_IMAGE} AS build
ARG BACKEND_CONTEXT=.
ARG BAUKIT_CONTEXT=.
ARG BAUKIT_DESTINATION=/tmp/unused-baukit-context
ARG LIMITS_FILE=limits.json
# Context arguments.
COPY ${BACKEND_CONTEXT}/ /workspace/
COPY ${BAUKIT_CONTEXT}/ ${BAUKIT_DESTINATION}/
COPY ${LIMITS_FILE} /limits.json
COPY ["fixtures/a b.json", "/fixtures/a b.json"]
RUN --mount=type=cache,id=x,target=/workspace/target \\
    find /workspace ${BAUKIT_DESTINATION} /limits.json -type f
FROM scratch AS api
COPY --from=build /out/api /app/api
"""


class ListTest(ScratchRepository):
    def setUp(self) -> None:
        super().setUp()
        self.write("backend/Dockerfile", GENERATED)
        for path in ("fixtures/a b.json", "web/app.ts", "web/deep/x.txt", "compose.yaml"):
            self.write(path, "x\n")
        self.write(".dockerignore", "target\n")
        self.commit("generated Dockerfile")

    def run_list(self) -> subprocess.CompletedProcess:
        return subprocess.run(
            [sys.executable, "-B", "scripts/backend-image-inputs.py", "--list"],
            cwd=self.root,
            check=False,
            capture_output=True,
            text=True,
        )

    def listed(self) -> set[str]:
        result = self.run_list()
        self.assertEqual(result.returncode, 0, result.stderr)
        return set(result.stdout.splitlines())

    def add(self, lines: str) -> None:
        self.write("backend/Dockerfile", GENERATED + lines)
        self.commit("change the Dockerfile")

    def test_lists_the_backend_the_copied_files_and_what_the_smoke_test_reads(self) -> None:
        listed = self.listed()
        expected = {
            "backend/Dockerfile",
            "backend/Cargo.lock",
            LIMITS,
            "limits.json",
            "fixtures/a b.json",
            ".dockerignore",
            "compose.yaml",
            "scripts/backend-image-inputs.py",
        }
        self.assertEqual(expected - listed, set())
        self.assertEqual({"web/app.ts", "unrelated.json", "README.md"} & listed, set())

    def test_finds_each_way_to_read_a_file_of_another_folder(self) -> None:
        for line in (
            "COPY web/app.ts /a/\n",
            "COPY web/ /a/\n",
            "copy web/*.ts /a/\n",
            "COPY --chown=1:1 --chmod=0555 ./web/app.ts /a/\n",
            "COPY README.md \\\n  # why\n  web/app.ts /a/\n",
            'COPY ["web/app.ts", "/a/"]\n',
            "ADD web /a/\n",
            "ARG SOURCE=web\nCOPY ${SOURCE}/app.ts /a/\n",
            "ARG OTHER SOURCE=web\nCOPY ${SOURCE}/app.ts /a/\n",
            "ENV SOURCE web\nCOPY ${SOURCE}/app.ts /a/\n",
            "ENV OTHER=1 SOURCE='web'\nCOPY ${SOURCE}/app.ts /a/\n",
            "ENV NOTE it's SOURCE=docs\nARG SOURCE=web\nCOPY ${SOURCE}/app.ts /a/\n",
            "COPY . /a/\n",
            "RUN --mount=type=bind,source=web,target=/a cat /a/app.ts\n",
            "RUN --mount=target=/a cat /a/web/app.ts\n",
            "RUN cat /tmp/unused-baukit-context/web/app.ts\n",
            "RUN cat ${BAUKIT_DESTINATION}/web/app.ts\n",
        ):
            with self.subTest(line=line):
                self.add(line)
                self.assertIn("web/app.ts", self.listed())

    def test_finds_an_included_file_that_no_line_copies(self) -> None:
        self.write(
            "backend/crates/domain/src/lib.rs",
            'pub mod limits;\nconst A: &str = include_str!("../../../../web/app.ts");\n',
        )
        self.commit("include a web file")
        self.assertIn("web/app.ts", self.listed())

    def test_other_stages_and_downloads_read_no_tracked_file(self) -> None:
        self.add("ADD https://example.invalid/web/app.ts /a/\nCOPY --from=build web/app.ts /a/\n")
        self.assertNotIn("web/app.ts", self.listed())

    def test_fails_when_it_cannot_tell_what_is_copied(self) -> None:
        for line, reason in (
            ("ARG SOURCE\nCOPY ${SOURCE} /a/\n", "SOURCE has no single value"),
            ("ARG SOURCE B=1\nCOPY $SOURCE /a/\n", "SOURCE has no single value"),
            ("ARG S=a\nENV S=b\nCOPY $S /a/\n", "S has no single value"),
            ("ARG S=a\nCOPY ${S:-web} /a/\n", "cannot read"),
            ("ONBUILD COPY web /a/\n", "ONBUILD"),
            ("COPY web/** /a/\n", "**"),
        ):
            with self.subTest(line=line):
                self.add(line)
                result = self.run_list()
                self.assertEqual((result.returncode, result.stdout), (1, ""))
                self.assertIn(reason, result.stderr)

    def test_a_copy_that_git_does_not_track_has_its_own_exit_code(self) -> None:
        self.write(".gitignore", ".build/\n")
        for line in (
            "COPY .build/inventory /i/\n",
            "ADD web/app.ts .build/inventory /i/\n",
            "RUN --mount=type=bind,source=.build/inventory,target=/i cat /i/a.json\n",
        ):
            with self.subTest(line=line):
                self.add(line)
                self.write(".build/inventory/a.json", "{}\n")
                result = self.run_list()
                self.assertEqual(result.returncode, 3)
                self.assertIn(".build/inventory", result.stderr)
                self.assertIn("backend/Dockerfile", result.stdout.splitlines())


if __name__ == "__main__":
    unittest.main()
