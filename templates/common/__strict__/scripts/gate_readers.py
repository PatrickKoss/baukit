"""Finds the steps that read a folder whose `quality.affected` glob replaces the wider ones.

A glob in `quality.affected_replaces` promises to list every step that reads its files. This check
looks for the folder's name in the test files and scripts that the gate's steps run. When such a
file names the folder and its step is neither listed nor run on every change, the check fails.

It follows the paths that a step's shell code names, the package scripts it runs, and the paths and
imports in those files. It misses a path that code builds without the folder's name, an import whose
target only runs decide, and what a tool searches by itself. A file that names the folder and that
it cannot trace to a step is printed, not failed.
"""

from __future__ import annotations

import json
import os
import re
from collections.abc import Callable, Iterable, Iterator, Mapping
from dataclasses import dataclass
from functools import cache
from pathlib import Path, PurePosixPath

from gate import (
    Step,
    base_token,
    docs_only_paths,
    matches,
    parse_steps,
    replacing_globs,
    select_path,
    shared_paths,
)
from gate_images import IMAGES_STEP
from gate_results import EVERY_CHANGE_MODES, cache_settings

CODE_SUFFIXES = (".py", ".sh", ".mjs", ".cjs", ".js", ".jsx", ".ts", ".tsx", ".rs")
RESOLVED_SUFFIXES = ("", ".ts", ".tsx", ".mjs", ".js", ".cjs", ".jsx", "/index.ts", "/index.tsx")
NAMED_FILE = re.compile(r"[\w.@/-]*\w\.(?:py|sh|[cm]?[jt]sx?)\b")
IMPORT = re.compile(r"""["'](\.\.?/[^"'\s]+|@/[^"'\s]+)["']""")
PYTHON_IMPORT = re.compile(r"\b(?:from|import)\s+(\w+)")
PACKAGE_SCRIPT = re.compile(r"--dir\s+(\S+)\s+(?:run\s+)?([\w:-]+)")
NESTED_SCRIPT = re.compile(r"\b(?:pnpm|npm)\s+(?:run\s+)?([\w:-]+)")
WILDCARD = re.compile(r"[*?]")
UNKNOWN_PART = re.compile(r"[*?$`{}<>|\\%()\[\]]")
UNKNOWN_FILE = "a-file-no-test-names"
HOME = re.compile(r"(?:~|\$HOME|\$\{HOME\}|\$\{\w+:-\$HOME)/$")


@dataclass(frozen=True)
class NotRead:
    """Files that name a replaced folder and read none of its files, neither themselves nor through
    a script they start, with the reason. A product may lack the files of an `optional` entry."""

    files: tuple[str, ...]
    reason: str
    optional: bool = False


@dataclass(frozen=True)
class Folder:
    """The folder of a replacing glob, or the one file that a glob without a wildcard names."""

    glob: str
    path: str

    @classmethod
    def of(cls, glob: str) -> Folder | None:
        wildcard = WILDCARD.search(glob)
        path = glob if wildcard is None else glob[: wildcard.start()].rpartition("/")[0]
        return cls(glob, path) if path else None

    @property
    def unknown_file(self) -> str:
        """A path that the glob matches and that no narrower entry was written for."""
        return self.glob.replace("**/", "").replace("**", UNKNOWN_FILE).replace("*", UNKNOWN_FILE)

    @property
    def mention(self) -> re.Pattern[str]:
        name = PurePosixPath(self.path).name
        bounded = rf"(?<![\w.-]){re.escape(name)}(?![\w-]|\.\w)"
        if not name.startswith("."):
            bounded = rf"(?:(?<=[/'\"`]){re.escape(name)}(?![\w-]|\.\w)|{bounded}(?=/))"
        return re.compile(rf"{bounded}(?P<below>[^\s'\"`,;)]*)")

    def named_paths(self, code: str) -> Iterator[str]:
        """The files below the folder that the code names; `unknown_file` when it names any."""
        for match in self.mention.finditer(code):
            if HOME.search(code[: match.start()]):
                continue
            below = match["below"].strip("/")
            target = Path(self.path, below)
            if Path(self.path).is_file() or (below and target.is_file()):
                yield target.as_posix()
            elif UNKNOWN_PART.search(below) or not PurePosixPath(below).suffix:
                yield self.unknown_file


@dataclass(frozen=True)
class Finding:
    file: str
    step: str
    glob: str
    path: str

    def __str__(self) -> str:
        return (
            f'{self.file} names {self.path} and step `{self.step}` runs it, but quality.affected."'
            f'{self.glob}" replaces the wider globs and does not list `{self.step}`'
        )


@cache
def read_text(path: str) -> str:
    return Path(path).read_text(encoding="utf-8", errors="replace")


def package_of(path: str) -> str:
    for directory in PurePosixPath(path).parents:
        if Path(directory, "package.json").is_file():
            return directory.as_posix()
    return "."


def existing(candidates: Iterable[str]) -> str | None:
    root = os.getcwd()
    for candidate in candidates:
        path = os.path.normpath(candidate)
        if os.path.isfile(path) and os.path.abspath(path).startswith(root + os.sep):
            return path
    return None


class Trace:
    """Follows a step to the files it runs."""

    def __init__(self, code_of_text: Callable[[str], str], leaves: Callable[[str], bool]) -> None:
        """`leaves` names the files whose own references do not count."""
        self.code_of_text = code_of_text
        self.leaves = leaves
        self.followed: dict[str, frozenset[str]] = {}

    def code(self, path: str) -> str:
        return self.code_of_text(read_text(path))

    def package_scripts(self, package: str) -> Mapping[str, str]:
        manifest = Path(package, "package.json")
        if not manifest.is_file():
            return {}
        return json.loads(read_text(manifest.as_posix())).get("scripts", {})

    def script_files(self, package: str, name: str, seen: set[str]) -> set[str]:
        command = self.package_scripts(package).get(name)
        if command is None or name in seen:
            return set()
        seen.add(name)
        found = self.named_files(command, f"{package}/package.json")
        for nested in NESTED_SCRIPT.findall(command):
            found |= self.script_files(package, nested, seen)
        return found

    def named_files(self, code: str, source: str) -> set[str]:
        """The files of the repository that the code in `source` names."""
        directory = PurePosixPath(source).parent.as_posix()
        package = package_of(source)
        found = set()
        for name in NAMED_FILE.findall(code):
            relative = name.lstrip("/")
            bases = ("", f"{directory}/", f"{package}/")
            found.add(existing(base + relative for base in bases))
        for name in IMPORT.findall(code):
            bases = (
                (f"{package}/{name[2:]}", f"{package}/src/{name[2:]}")
                if name.startswith("@/")
                else (f"{directory}/{name}",)
            )
            found.add(existing(base + suffix for base in bases for suffix in RESOLVED_SUFFIXES))
        if source.endswith(".py"):
            for name in PYTHON_IMPORT.findall(code):
                found.add(existing((f"{directory}/{name}.py", f"scripts/{name}.py")))
        return {path for path in found if path is not None}

    def files(self, start: Iterable[str]) -> set[str]:
        """The files and everything they name, directly or through another file."""
        pending = list(start)
        found: set[str] = set()
        while pending:
            path = pending.pop()
            if path in found:
                continue
            found.add(path)
            if self.leaves(path):
                continue
            if path not in self.followed:
                self.followed[path] = frozenset(self.named_files(self.code(path), path))
            pending += self.followed[path]
        return found

    def step_files(self, code: str) -> set[str]:
        start = self.named_files(code, "scripts/quality-gate.sh")
        for package, name in PACKAGE_SCRIPT.findall(code):
            start |= self.script_files(package.strip("\"'"), name, set())
        return self.files(start)


class Coverage:
    """Whether a changed path reruns a step."""

    def __init__(self, settings: dict) -> None:
        self.settings = settings
        self.affected = settings.get("quality", {}).get("affected", {})

    def reruns(self, step: Step, path: str) -> bool:
        image_inputs = cache_settings(self.settings).get("image_inputs")
        if step.name == IMAGES_STEP and image_inputs is not None:
            if any(matches(glob, path) for glob in image_inputs):
                return True
        elif step.mode in EVERY_CHANGE_MODES:
            return True
        chosen = select_path(
            path,
            self.affected,
            shared_paths(self.settings),
            docs_only_paths(self.settings),
            replacing_globs(self.settings),
        )
        tokens = {base_token(token) for glob in chosen.globs for token in self.affected[glob]}
        return chosen.full or bool(tokens & step.tokens)


@dataclass(frozen=True)
class GateView:
    """The output of `--list-steps`, the code of each step, the step of each test file and the
    scripts that hold the steps."""

    listing: str
    step_code: Callable[[str], str]
    test_steps: Mapping[str, str]
    scripts: frozenset[str]


@dataclass
class Readers:
    findings: list[Finding]
    untraced: list[str]
    errors: list[str]


def find_readers(
    settings: dict,
    gate: GateView,
    code_of_text: Callable[[str], str],
    files: Iterable[str],
    waivers: list[NotRead],
) -> Readers:
    """Every file that names a replaced folder and belongs to a step the glob leaves out."""
    result = Readers([], [], [])
    folders = []
    for glob in replacing_globs(settings):
        folder = Folder.of(glob)
        if folder is None:
            result.errors.append(f'quality.affected_replaces: "{glob}" starts with no folder')
        else:
            folders.append(folder)
    if not folders:
        return result

    coverage = Coverage(settings)
    unused = {id(waiver): waiver for waiver in waivers if not waiver.optional}

    def waiver_of(path: str) -> NotRead | None:
        return next(
            (entry for entry in waivers if any(matches(glob, path) for glob in entry.files)), None
        )

    trace = Trace(code_of_text, lambda path: path in gate.scripts or waiver_of(path) is not None)

    traced: set[str] = set()
    findings: set[Finding] = set()

    def check(step: Step, source: str, code: str) -> None:
        for folder in folders:
            for path in folder.named_paths(code):
                if coverage.reruns(step, path):
                    continue
                waiver = waiver_of(source)
                if waiver is None:
                    findings.add(Finding(source, step.name, folder.glob, folder.path))
                else:
                    unused.pop(id(waiver), None)

    for step in parse_steps(gate.listing):
        code = gate.step_code(step.name)
        check(step, f"the gate script's step_{step.name.replace('-', '_')}", code)
        own_tests = [path for path, name in gate.test_steps.items() if name == step.name]
        for path in (trace.step_files(code) | trace.files(own_tests)) - gate.scripts:
            traced.add(path)
            check(step, path, trace.code(path))

    for path in files:
        if (
            path not in traced | gate.scripts
            and path.endswith(CODE_SUFFIXES)
            and Path(path).is_file()
        ):
            code = trace.code(path)
            if any(True for folder in folders for _ in folder.named_paths(code)):
                result.untraced.append(path)
    result.findings = sorted(findings, key=lambda finding: (finding.file, finding.step))
    for waiver in waivers:
        if not waiver.reason.strip():
            result.errors.append(f"[[not_read]] for {', '.join(waiver.files)} gives no reason")
    for waiver in unused.values():
        result.errors.append(
            f"[[not_read]] for {', '.join(waiver.files)} matches no file that needs it"
        )
    return result
