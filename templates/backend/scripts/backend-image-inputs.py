#!/usr/bin/env python3
"""Prints the files the backend image depends on that changed since a base revision, one per line.

The debug build of the workspace hides three kinds of change that break the image build or the
start of the image: the Dockerfile, the lockfile, and a file that `include_str!` or `include_bytes!`
reads, because the image build sees only what the Dockerfile copies. The included files come from
the sources. A source that starts to include a file counts as a change of that file, and so does a
change of a source with an include whose path this script cannot read.

Tests, benchmarks, examples and fuzz targets are not part of the image.

Usage: backend-image-inputs.py --base REVISION
"""

import argparse
import os
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
BACKEND = "backend"
ALWAYS = (f"{BACKEND}/Dockerfile", f"{BACKEND}/Cargo.lock")
OUTSIDE_THE_IMAGE = {"tests", "benches", "examples", "fuzz"}
INCLUDE = re.compile(r"\binclude_(?:str|bytes)!\s*[(\[{]\s*(?=(?P<argument>[^;]*))")
LITERAL = re.compile(r'r?#*"(?P<path>[^"\\]*)"')
FROM_CRATE = re.compile(
    r'concat!\s*\(\s*env!\s*\(\s*"CARGO_MANIFEST_DIR"\s*\)\s*,\s*"(?P<path>[^"\\]*)"\s*,?\s*\)'
)


@dataclass
class Includes:
    files: set[str] = field(default_factory=set)
    unreadable: bool = False


class Repository:
    def __init__(self, root: Path) -> None:
        self.root = root

    def git(self, *arguments: str) -> str:
        return run_process(
            ["git", *arguments], cwd=self.root, capture_output=True, text=True, check=True
        ).stdout

    def paths(self, *arguments: str) -> set[str]:
        return {path for path in self.git(*arguments).split("\0") if path}

    def changed_since(self, base: str) -> set[str]:
        tracked = self.paths("diff", "--name-only", "--no-renames", "-z", base, "--")
        return tracked | self.paths("ls-files", "-z", "--others", "--exclude-standard")

    def sources(self) -> set[str]:
        listed = self.paths(
            "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", f"{BACKEND}/*.rs"
        )
        return {path for path in listed if (self.root / path).is_file() and in_image(path)}

    def text_at(self, base: str, path: str) -> str:
        shown = run_process(
            ["git", "show", f"{base}:{path}"], cwd=self.root, capture_output=True, text=True
        )
        return shown.stdout if shown.returncode == 0 else ""


def in_image(source: str) -> bool:
    return OUTSIDE_THE_IMAGE.isdisjoint(PurePosixPath(source).parts[:-1])


def crate_of(root: Path, source: str) -> str:
    """The directory of the closest Cargo.toml, which CARGO_MANIFEST_DIR names."""
    for parent in PurePosixPath(source).parents:
        if (root / parent / "Cargo.toml").is_file():
            return str(parent)
    return BACKEND


def includes(root: Path, source: str, text: str) -> Includes:
    found = Includes()
    for match in INCLUDE.finditer(text):
        argument = match["argument"]
        if literal := LITERAL.match(argument):
            directory, path = str(PurePosixPath(source).parent), literal["path"]
        elif from_crate := FROM_CRATE.match(argument):
            directory, path = crate_of(root, source), from_crate["path"].lstrip("/")
        else:
            found.unreadable = True
            continue
        found.files.add(os.path.normpath(os.path.join(directory, path)))
    return found


def changed_inputs(repository: Repository, base: str) -> set[str]:
    """The Dockerfile, the lockfile and the included files that differ from `base`."""
    changed = repository.changed_since(base)
    found = {path for path in ALWAYS if path in changed}
    for source in repository.sources():
        text = (repository.root / source).read_text(encoding="utf-8")
        now = includes(repository.root, source, text)
        found |= now.files & changed
        if source not in changed:
            continue
        found |= (
            now.files - includes(repository.root, source, repository.text_at(base, source)).files
        )
        if now.unreadable:
            found.add(source)
    return found


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True, help="revision to compare the working tree with")
    arguments = parser.parse_args(argv)
    for path in sorted(changed_inputs(Repository(ROOT), arguments.base)):
        print(path)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
