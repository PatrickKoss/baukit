#!/usr/bin/env python3
"""Prints the files the backend image depends on that changed since a base revision, one per line.

The debug build of the workspace hides three kinds of change that break the image build or the
start of the image: the Dockerfile, the lockfile, and a file that `include_str!` or `include_bytes!`
reads, because the image build sees only what the Dockerfile copies. The included files come from
the sources. A source that starts to include a file counts as a change of that file, and so does a
change of a source with an include whose path this script cannot read.

Tests, benchmarks, examples and fuzz targets are not part of the image. A file outside `backend/`
that the Dockerfile copies, a `.dockerignore` and `backend/image-smoke.env` count as well.

With `--list` it prints every tracked file that the image build and its smoke test read. The gate
keys a cached pass of the step `images` on them. It exits 1 when a copied path depends on something
it cannot read, such as a build argument without a default. It exits 3 when the Dockerfile copies a
path that matches no tracked file, such as a folder that a script writes before the build. The list
is then complete except for what that path is made from. `--base` names such a path on stderr.

Usage: backend-image-inputs.py --base REVISION | --list
"""

import argparse
import fnmatch
import json
import os
import re
import shlex
import sys
from collections.abc import Iterable, Iterator
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
BACKEND = "backend"
DOCKERFILE = f"{BACKEND}/Dockerfile"
IGNORE_FILES = (".dockerignore", f"{DOCKERFILE}.dockerignore")
ALWAYS = (DOCKERFILE, f"{BACKEND}/Cargo.lock", *IGNORE_FILES, f"{BACKEND}/image-smoke.env")
READ_BY_THE_SMOKE_TEST = (BACKEND, "scripts", "baukit.toml", "compose.yaml", *IGNORE_FILES)
SMOKE_BUILD_ARGUMENTS = {"BACKEND_CONTEXT": BACKEND}
UNTRACKED_COPY_EXIT = 3
UNUSED_CONTEXT = "unused-baukit-context"
UNUSED_CONTEXT_COPY = "COPY ${BAUKIT_CONTEXT}/ ${BAUKIT_DESTINATION}/"
UNUSED_CONTEXT_MENTIONS = re.compile(
    rf"ARG BAUKIT_DESTINATION=/\S+/{UNUSED_CONTEXT}(?= )"
    rf"|{re.escape(UNUSED_CONTEXT_COPY)}"
    r"|find /workspace \$\{BAUKIT_DESTINATION\} /limits\.json"
)
VARIABLE = re.compile(r"\$(?:\{(?P<braced>\w+)\}|(?P<plain>\w+))")
OUTSIDE_THE_IMAGE = {"tests", "benches", "examples", "fuzz"}
INCLUDE = re.compile(r"\binclude_(?:str|bytes)!\s*[(\[{]\s*(?=(?P<argument>[^;]*))")
LITERAL = re.compile(r'r?#*"(?P<path>[^"\\]*)"')
FROM_CRATE = re.compile(
    r'concat!\s*\(\s*env!\s*\(\s*"CARGO_MANIFEST_DIR"\s*\)\s*,\s*"(?P<path>[^"\\]*)"\s*,?\s*\)'
)


class UnreadableError(Exception):
    pass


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

    def tracked(self) -> set[str]:
        return self.paths("ls-files", "-z", "--cached")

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


def instructions(text: str) -> Iterator[str]:
    """The Dockerfile's instructions, each on one line and without comments."""
    if re.search(r"^#\s*escape\s*=", text, re.IGNORECASE | re.MULTILINE):
        raise UnreadableError("the Dockerfile sets another escape character")
    pending = ""
    for line in text.splitlines():
        if line.lstrip().startswith("#"):
            continue
        pending += line.strip()
        if pending.endswith("\\"):
            pending = pending[:-1] + " "
        elif pending:
            yield " ".join(pending.split())
            pending = ""
    if pending:
        yield pending


def assignments(keyword: str, rest: str) -> Iterator[tuple[str, str]]:
    """The names that an ARG or ENV gives a value. `ENV NAME value` takes the rest of the line."""
    name, _, value = rest.partition(" ")
    if keyword == "ENV" and "=" not in name:
        yield name, value.strip("\"'")
        return
    try:
        words = shlex.split(rest)
    except ValueError as error:
        raise UnreadableError(f"the Dockerfile sets {rest}: {error}") from error
    for word in words:
        name, equals, value = word.partition("=")
        if equals:
            yield name, value


def build_variables(lines: Iterable[str]) -> dict[str, set[str]]:
    """Every value that an ARG default, an ENV or the smoke test gives a name."""
    values: dict[str, set[str]] = {}
    for line in lines:
        keyword, _, rest = line.partition(" ")
        if keyword.upper() not in ("ARG", "ENV"):
            continue
        for name, value in assignments(keyword.upper(), rest):
            values.setdefault(name, set()).add(value)
    return values | {name: {value} for name, value in SMOKE_BUILD_ARGUMENTS.items()}


def expand(source: str, variables: dict[str, set[str]]) -> str:
    def value_of(match: re.Match[str]) -> str:
        name = match["braced"] or match["plain"]
        values = variables.get(name, set())
        if len(values) != 1:
            raise UnreadableError(f"the Dockerfile copies {source}, and {name} has no single value")
        return next(iter(values))

    expanded = VARIABLE.sub(value_of, source)
    if "$" in expanded:
        raise UnreadableError(f"the Dockerfile copies {source}, a path this script cannot read")
    return expanded


def copied_words(arguments: str) -> list[str]:
    """The sources of a COPY or ADD that reads the build context."""
    while flag := re.match(r"--([\w-]+)(?:=(\S+))?\s+", arguments):
        if flag[1] == "from":
            return []
        arguments = arguments[flag.end() :]
    try:
        words = json.loads(arguments) if arguments.startswith("[") else shlex.split(arguments)
    except ValueError as error:
        raise UnreadableError(f"the Dockerfile copies {arguments}: {error}") from error
    return [word for word in words[:-1] if "://" not in word and not word.startswith("<<")]


def mounted_words(arguments: str) -> Iterator[str]:
    """The build context paths that the bind mounts of a RUN read."""
    for mount in re.findall(r"--mount=(\S+)", arguments):
        options = dict(option.partition("=")[::2] for option in mount.split(","))
        if options.get("type", "bind") == "bind" and "from" not in options:
            yield options.get("source") or options.get("src") or "."


def copies_unused_context(line: str, text: str) -> bool:
    """Whether this is the generated copy of the whole context to a folder that no build reads."""
    if line != UNUSED_CONTEXT_COPY:
        return False
    rest, _ = UNUSED_CONTEXT_MENTIONS.subn("", " ".join(text.split()))
    return UNUSED_CONTEXT not in rest and "BAUKIT_DESTINATION" not in rest


def context_sources(text: str) -> set[str]:
    """The paths of the build context that the Dockerfile reads, as patterns of COPY."""
    lines = list(instructions(text))
    variables = build_variables(lines)
    found: set[str] = set()
    for line in lines:
        keyword, _, arguments = line.partition(" ")
        keyword = keyword.upper()
        if keyword == "ONBUILD":
            raise UnreadableError("the Dockerfile has an ONBUILD instruction")
        words: Iterable[str] = ()
        if keyword in ("COPY", "ADD") and not copies_unused_context(line, text):
            words = copied_words(arguments)
        elif keyword == "RUN":
            words = mounted_words(arguments)
        for word in words:
            source = os.path.normpath("/" + expand(word, variables)).strip("/")
            if "**" in source:
                raise UnreadableError(f"the Dockerfile copies {word}, a path with **")
            found.add(source)
    return found


def lies_in(path: str, sources: Iterable[str]) -> bool:
    """Whether a pattern of COPY names the path or a directory above it."""
    parts = path.split("/")
    for source in sources:
        names = source.split("/") if source else []
        if len(names) <= len(parts) and all(map(fnmatch.fnmatchcase, parts, names)):
            return True
    return False


def copied_sources(repository: Repository) -> set[str]:
    text = (repository.root / DOCKERFILE).read_text(encoding="utf-8")
    return context_sources(text)


def untracked_copies(repository: Repository, sources: Iterable[str], files: set[str]) -> list[str]:
    """The copied paths that match none of the files. Git ignores them or they do not exist."""
    known = files | repository.tracked()
    return sorted(
        source for source in sources if not any(lies_in(path, [source]) for path in known)
    )


def read_files(repository: Repository) -> set[str]:
    """Every tracked file that the image build and its smoke test read."""
    sources = copied_sources(repository) | set(READ_BY_THE_SMOKE_TEST)
    tracked = repository.tracked()
    found = {path for path in tracked if lies_in(path, sources)}
    for source in repository.sources():
        text = (repository.root / source).read_text(encoding="utf-8")
        for path in includes(repository.root, source, text).files:
            target = os.path.relpath(
                os.path.realpath(repository.root / path), repository.root.resolve()
            )
            found |= {path, target} & tracked
    return found


def changed_copies(repository: Repository, changed: set[str]) -> set[str]:
    """The changed files outside `backend/` that the Dockerfile copies. All of them count when its
    copies are unreadable."""
    outside = {path for path in changed if not lies_in(path, [BACKEND])}
    if not (repository.root / DOCKERFILE).is_file():
        return set()
    try:
        sources = copied_sources(repository)
    except UnreadableError:
        return outside
    if untracked := untracked_copies(repository, sources, changed):
        print(
            f"backend-image-inputs: the Dockerfile copies {', '.join(untracked)}, "
            "which git does not track. A change there is not checked.",
            file=sys.stderr,
        )
    return {path for path in outside if lies_in(path, sources)}


def changed_inputs(repository: Repository, base: str) -> set[str]:
    """The files that can break the image build or its start and differ from `base`."""
    changed = repository.changed_since(base)
    found = {path for path in ALWAYS if path in changed} | changed_copies(repository, changed)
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
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--base", help="revision to compare the working tree with")
    mode.add_argument("--list", action="store_true", help="print every tracked file the step reads")
    arguments = parser.parse_args(argv)
    repository = Repository(ROOT)
    untracked: list[str] = []
    if arguments.base is not None:
        paths = changed_inputs(repository, arguments.base)
    else:
        try:
            paths = read_files(repository)
            untracked = untracked_copies(repository, copied_sources(repository), set())
        except (UnreadableError, OSError) as error:
            print(f"backend-image-inputs: {error}", file=sys.stderr)
            return 1
    for path in sorted(paths):
        print(path)
    if untracked:
        print(
            f"backend-image-inputs: the Dockerfile copies {', '.join(untracked)}, "
            "which git does not track",
            file=sys.stderr,
        )
        return UNTRACKED_COPY_EXIT
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
