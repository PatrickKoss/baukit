#!/usr/bin/env python3
"""Maps every test file to the gate step that runs it, and fails on a file that no step runs.

It also fails when a step reads a folder whose glob in `quality.affected_replaces` leaves the step
out (gate_readers.py).

Reads `scripts/test-inventory.toml` and, when it exists, `scripts/test-inventory.local.toml`. It
compiles and runs nothing. `docs/quality-gate.md` describes the settings.
"""

from __future__ import annotations

import argparse
import os
import re
import sys
import tomllib
from collections.abc import Callable, Iterable, Iterator
from dataclasses import dataclass, field, replace
from functools import cache, cached_property
from pathlib import Path, PurePosixPath

from gate_counts import repository_files
from gate_readers import GateView, NotRead, Readers, find_readers
from process_runner import run_process
from step_count import note

MANIFEST = "baukit.toml"
CONFIGS = ("scripts/test-inventory.toml", "scripts/test-inventory.local.toml")
TEST_NAME = re.compile(
    r"""(
      test_.*\.(py|sh)
    | .*_test\.py
    | .*\.test\.(py|sh|[cm]?[jt]sx?|ya?ml)
    | .*\.spec\.[cm]?[jt]sx?
    | .*\.browser\.[cm]?[jt]sx?
    | .*-conformance\.[cm]?js
    | test-.*\.(sh|[cm]?js)
    | .*-test\.(sh|yml)
    | (chainsaw|kyverno)-test\.yaml
    )""",
    re.VERBOSE,
)
RUST_TEST = re.compile(r"#\[(\w+::)*test\b|^\s*proptest!", re.MULTILINE)
RUST_IGNORED = re.compile(r"^\s*#\[ignore\b", re.MULTILINE)
RUST_MODULE = re.compile(r"\bmod\s+(?:r#)?\w+\s*;")
RUST_TOKEN = re.compile(
    r"""
      //[^\n]*
    | \b[bc]?r(?P<hashes>\#*)".*?"(?P=hashes)
    | "(?:[^"\\]|\\.)*"
    | '(?:[^'\\]|\\.[^']*)'
    | (?P<comment>/\*)
    | (?P<attribute>\#!?\[)
    | \bmod\s+(?:r\#)?(?P<module>\w+)\s*(?P<end>[;{])
    | (?P<mark>[;{}\[\]])
    """,
    re.VERBOSE | re.DOTALL,
)
COMMENT_EDGE = re.compile(r"/\*|\*/")
RUST_PATH = re.compile(r'\bpath\s*=\s*"([^"]+)"')
DIRECTORY_BELOW = re.compile(r"\{dir:([^}]+)\}")
CFG = re.compile(r"#!?\[cfg\((.*?)\)\]", re.DOTALL)
CFG_TOKEN = re.compile(r'\s*(\w+\s*=\s*"[^"]*"|\w+|[(),])')
COMMENT_PREFIXES = ("#", "//")
KNOWN_CFG = {"test": True, "unix": True, "kani": False, "loom": False, "miri": False}


class ConfigError(Exception):
    pass


def glob_regex(pattern: str) -> re.Pattern[str]:
    """`**/` matches any directories, `*` and `?` stay within one name, `{a,b}` matches either."""
    parts = re.split(r"(\*\*/|\*\*|\*|\?|\{[^}]*\})", pattern)
    fixed = {"**/": "(?:.*/)?", "**": ".*", "*": "[^/]*", "?": "[^/]"}
    translated = (
        fixed.get(part)
        or (
            "(?:" + "|".join(map(re.escape, part[1:-1].split(","))) + ")"
            if part.startswith("{")
            else re.escape(part)
        )
        for part in parts
    )
    return re.compile("".join(translated))


def matches(path: str, patterns: Iterable[str]) -> bool:
    return any(compiled_glob(pattern).fullmatch(path) for pattern in patterns)


compiled_glob = cache(glob_regex)


def joined_code(text: str) -> str:
    """`text` without comment lines, with every run of white space as one space."""
    lines = (line for line in text.splitlines() if not line.lstrip().startswith(COMMENT_PREFIXES))
    return " ".join(" ".join(lines).replace("\\ ", " ").split())


def shell_functions(text: str) -> dict[str, str]:
    """The body of each function that starts in the first column."""
    functions: dict[str, str] = {}
    name = None
    for line in text.splitlines():
        if name is None:
            start = re.match(r"(\w+)\(\)\s*[{(]", line)
            if start is None:
                continue
            name = start[1]
            functions[name] = line[start.end() :]
            if re.search(r"[})]\s*$", line):
                name = None
        elif re.match(r"[})]", line):
            name = None
        else:
            functions[name] += f"\n{line}"
    return functions


def cfg_holds(expression: str, has_feature: Callable[[str], bool]) -> bool | None:
    """Whether a `cfg` expression holds in the test run; None for a predicate this cannot know."""
    words = CFG_TOKEN.findall(expression)

    def parse() -> bool | None:
        word = words.pop(0)
        if not words or words[0] != "(":
            name, _, value = (part.strip() for part in word.partition("="))
            return has_feature(value.strip('"')) if name == "feature" else KNOWN_CFG.get(name)
        words.pop(0)
        values = []
        while words[0] != ")":
            values.append(parse())
            if words[0] == ",":
                words.pop(0)
        words.pop(0)
        if word == "not":
            return None if values[0] is None else not values[0]
        decisive = word == "any"
        if decisive in values:
            return decisive
        return None if None in values else not decisive

    return parse()


@dataclass(frozen=True)
class Evidence:
    """Text that shows that a step runs a test file; without `file` the step itself holds it.
    `within` names the list of that file that holds the text."""

    text: str
    file: str | None = None
    nearest: str | None = None
    within: str | None = None

    @classmethod
    def parse(cls, value: object) -> Evidence:
        if isinstance(value, str):
            return cls(value)
        if isinstance(value, dict) and "text" in value and not value.keys() - cls.__annotations__:
            return cls(**value)
        raise ConfigError(f"evidence is a text, or text with file or nearest, not {value!r}")


@dataclass(frozen=True)
class Run:
    """Says which step runs the files."""

    step: str
    files: tuple[str, ...]
    evidence: tuple[Evidence, ...]
    exclude: tuple[str, ...] = ()


@dataclass(frozen=True)
class RustRun:
    """Says which step runs the tests of a Cargo workspace, and with which features."""

    step: str
    manifest: str
    evidence: tuple[Evidence, ...]
    ignored: tuple[Evidence, ...] = ()
    features: str = "default"
    without_features: tuple[str, ...] = ()


@dataclass(frozen=True)
class NotRun:
    """Test files that no step runs, with the reason. A product may lack the files of an `optional`
    entry, or run them in a step of its own."""

    files: tuple[str, ...]
    reason: str
    optional: bool = False


@dataclass
class Config:
    gate: list[str] = field(default_factory=list)
    runs: list[Run] = field(default_factory=list)
    rust: list[RustRun] = field(default_factory=list)
    not_run: list[NotRun] = field(default_factory=list)
    not_read: list[NotRead] = field(default_factory=list)

    def read(self, path: str) -> None:
        data = tomllib.loads(Path(path).read_text(encoding="utf-8"))
        try:
            self.gate += data.pop("gate", [])
            self.runs += [
                Run(**{**table(entry), "files": tuple(entry["files"])})
                for entry in data.pop("run", [])
            ]
            self.rust += [RustRun(**table(entry)) for entry in data.pop("rust", [])]
            self.not_run += [
                NotRun(tuple(entry.pop("files")), **entry) for entry in data.pop("not_run", [])
            ]
            self.not_read += [
                NotRead(tuple(entry.pop("files")), **entry) for entry in data.pop("not_read", [])
            ]
        except (KeyError, TypeError) as error:
            raise ConfigError(f"{path}: {error}") from error
        if data:
            raise ConfigError(f"{path}: unknown keys {', '.join(sorted(data))}")


def table(entry: dict) -> dict:
    evidence = {
        key: tuple(map(Evidence.parse, entry[key]))
        for key in ("evidence", "ignored")
        if key in entry
    }
    lists = {key: tuple(entry[key]) for key in ("exclude", "without_features") if key in entry}
    return entry | lists | evidence


class Gate:
    """The gate scripts: which steps exist and what each runs."""

    def __init__(self, scripts: list[str]) -> None:
        self.functions: dict[str, str] = {}
        self.codes: dict[str, str] = {}
        for script in filter(lambda script: Path(script).is_file(), scripts):
            self.functions |= shell_functions(Path(script).read_text(encoding="utf-8"))
        listed = run_process(
            ["sh", scripts[0], "--list-steps"], capture_output=True, text=True, check=False
        )
        if listed.returncode != 0:
            raise ConfigError(f"{scripts[0]} --list-steps failed:\n{listed.stderr.strip()}")
        self.listing = listed.stdout
        self.steps = {line.split()[0] for line in listed.stdout.splitlines() if line.strip()}
        for workflow in Path(".github/workflows").glob("*.y*ml"):
            text = workflow.read_text(encoding="utf-8")
            self.steps |= set(re.findall(r"--step ([\w-]+)", text))

    def code(self, step: str) -> str:
        """The step's function and every function it names, directly or through another one."""
        if step not in self.codes:
            self.codes[step] = self.read_code(step)
        return self.codes[step]

    def read_code(self, step: str) -> str:
        pending = [f"step_{step.replace('-', '_')}"]
        bodies: dict[str, str] = {}
        while pending:
            name = pending.pop()
            if name in bodies or name not in self.functions:
                continue
            bodies[name] = self.functions[name]
            pending += re.findall(r"\w+", joined_code(bodies[name]))
        return joined_code("\n".join(bodies.values()))


@cache
def file_code(path: str) -> str:
    return joined_code(Path(path).read_text(encoding="utf-8")) if Path(path).is_file() else ""


def list_items(code: str, key: str) -> str:
    """What every list called `key` holds."""
    return " ".join(re.findall(rf"\b{re.escape(key)}\b[\"']?\s*[:=]\s*\[([^\]]*)\]", code))


def nearest(path: str, name: str) -> str | None:
    """The file `name` in the closest directory above `path`."""
    for directory in PurePosixPath(path).parents:
        if (Path(directory) / name).is_file():
            return (directory / name).as_posix()
    return None


@cache
def cargo_manifest(path: str) -> dict:
    return tomllib.loads(Path(path).read_text(encoding="utf-8"))


def package_directory(path: str) -> str:
    """The name of the closest directory above `path` that holds a package."""
    manifest = nearest(path, "Cargo.toml" if path.endswith(".rs") else "package.json")
    return PurePosixPath(manifest).parent.name if manifest else ""


def missing_evidence(
    gate: Gate, step: str, evidence: Iterable[Evidence], path: str, manifest: str = ""
) -> str | None:
    """Why the step does not run the file, or None."""
    if step not in gate.steps:
        return f"the gate has no step `{step}`"
    values = {
        "{path}": path,
        "{name}": PurePosixPath(path).name,
        "{stem}": PurePosixPath(path).stem,
        "{dir}": PurePosixPath(path).parent.as_posix(),
        "{package}": package_directory(path),
        "{manifest}": manifest,
    }
    for proof in evidence:
        text = proof.text
        for placeholder, value in values.items():
            text = text.replace(placeholder, value)
        text = DIRECTORY_BELOW.sub(lambda match: values["{dir}"].removeprefix(match[1]), text)
        source = proof.file or (nearest(path, proof.nearest) if proof.nearest else None)
        if source is None:
            place, code = f"step `{step}`", gate.code(step)
        else:
            place, code = source, file_code(source)
        if proof.within is not None:
            place, code = f"`{proof.within}` in {place}", list_items(code, proof.within)
        if " ".join(text.split()) not in code:
            return f"{place} does not contain `{text}`"
    return None


def targets(manifest: dict) -> list[dict]:
    """The target tables of a package."""
    tables = [manifest["lib"]] if "lib" in manifest else []
    for kind in ("test", "bin", "example", "bench"):
        tables += manifest.get(kind, [])
    return tables


class Workspace:
    """The packages of a Cargo workspace and the features its test run turns on."""

    def __init__(self, run: RustRun, files: Iterable[str]) -> None:
        self.run = run
        self.root = PurePosixPath(run.manifest).parent
        manifest = cargo_manifest(run.manifest)
        workspace = manifest.get("workspace", {})
        members = [self.join(member) for member in workspace.get("members", [])]
        excluded = [self.join(member) for member in workspace.get("exclude", [])]
        self.packages = {
            PurePosixPath(path).parent.as_posix(): cargo_manifest(path)
            for path in files
            if PurePosixPath(path).name == "Cargo.toml"
            and matches(PurePosixPath(path).parent.as_posix(), members)
            and not matches(PurePosixPath(path).parent.as_posix(), excluded)
        }
        if "package" in manifest:
            self.packages[self.root.as_posix()] = manifest

    @cached_property
    def named_targets(self) -> dict[str, str]:
        """The package of each target file that a manifest names, also outside the package."""
        return {
            os.path.normpath(PurePosixPath(package) / target["path"]): package
            for package, manifest in self.packages.items()
            for target in targets(manifest)
            if "path" in target
        }

    def join(self, member: str) -> str:
        return os.path.normpath(self.root / member)

    @cached_property
    def requested_features(self) -> dict[str, set[str]]:
        """The features that the workspace's dependency tables turn on, per package."""
        requested: dict[str, set[str]] = {}
        shared = cargo_manifest(self.run.manifest).get("workspace", {}).get("dependencies", {})
        tables = [shared]
        for manifest in self.packages.values():
            kinds = ("dependencies", "dev-dependencies", "build-dependencies")
            tables += [manifest.get(kind, {}) for kind in kinds]
        for dependencies in tables:
            for name, dependency in dependencies.items():
                if isinstance(dependency, dict):
                    package = dependency.get("package", name)
                    requested.setdefault(package, set()).update(dependency.get("features", []))
        return requested

    def has_feature(self, package: str, feature: str) -> bool:
        manifest = self.packages[package]
        if self.run.features == "all":
            optional = manifest.get("dependencies", {}).get(feature)
            declared = feature in manifest.get("features", {}) or optional is not None
            return declared and feature not in self.run.without_features
        table = manifest.get("features", {})
        pending = ["default", *self.requested_features.get(manifest["package"]["name"], ())]
        enabled: set[str] = set()
        while pending:
            name = pending.pop()
            if name not in enabled:
                enabled.add(name)
                pending += table.get(name, [])
        return feature in enabled


@dataclass(frozen=True)
class SourceFile:
    """A file as one `mod` line or target loads it."""

    path: str
    owns_directory: bool
    """Its modules lie beside it, as for `mod.rs`, a target's root and a `#[path]` file. Those of
    any other `name.rs` lie in `name/`."""


@dataclass(frozen=True)
class Module:
    """A `mod name;` line, with the attributes of the inline modules around it."""

    declared_in: str
    file: SourceFile
    attributes: str


@dataclass(frozen=True)
class Scope:
    """Where the `mod` lines in one block point, see
    https://doc.rust-lang.org/reference/items/modules.html#the-path-attribute"""

    modules: str
    paths: str
    attributes: str = ""

    @classmethod
    def of(cls, source: SourceFile) -> Scope:
        parent = os.path.dirname(source.path)
        return cls(parent if source.owns_directory else source.path.removesuffix(".rs"), parent)

    def inline(self, name: str, attributes: str) -> Scope:
        path = RUST_PATH.search(attributes)
        directory = os.path.join(self.paths, path[1]) if path else os.path.join(self.modules, name)
        return Scope(directory, directory, self.attributes + attributes)

    def files(self, name: str, attributes: str) -> list[SourceFile]:
        paths = RUST_PATH.findall(attributes)
        named = [SourceFile(os.path.normpath(os.path.join(self.paths, p)), True) for p in paths]
        if named and "cfg_attr" not in attributes:
            return named
        below = os.path.normpath(os.path.join(self.modules, name))
        return [*named, SourceFile(f"{below}.rs", False), SourceFile(f"{below}/mod.rs", True)]


def comment_end(text: str, start: int) -> int:
    """The end of the block comment that opens at `start`; Rust nests them."""
    depth = 0
    for edge in COMMENT_EDGE.finditer(text, start):
        depth += 1 if edge[0] == "/*" else -1
        if depth == 0:
            return edge.end()
    return len(text)


def rust_tokens(text: str, position: int = 0) -> Iterator[re.Match[str]]:
    """The attributes, `mod` lines, braces, brackets and semicolons outside comments and strings."""
    while token := RUST_TOKEN.search(text, position):
        position = token.end()
        if token["comment"]:
            position = comment_end(text, token.start())
        elif token["attribute"]:
            position = attribute_end(text, token.end())
        if token["attribute"] or token["module"] or token["mark"]:
            yield token


def attribute_end(text: str, start: int) -> int:
    """The end of the attribute whose content starts at `start`."""
    depth = 1
    for token in rust_tokens(text, start):
        depth += {"[": 1, "]": -1}.get(token[0], 0)
        if depth == 0:
            return token.end()
    return len(text)


def modules_of(source: SourceFile, text: str) -> Iterator[Module]:
    """The files that the `mod` lines of a source file name, also in inline modules."""
    scopes = [Scope.of(source)]
    attributes = ""
    for token in rust_tokens(text):
        if token["attribute"]:
            attribute = text[token.start() : attribute_end(text, token.end())]
            if attribute.startswith("#!"):
                scopes[-1] = replace(scopes[-1], attributes=scopes[-1].attributes + attribute)
            else:
                attributes += attribute
            continue
        scope = scopes[-1]
        if token["end"] == ";":
            for file in scope.files(token["module"], attributes):
                yield Module(source.path, file, scope.attributes + attributes)
        elif token["module"]:
            if RUST_PATH.search(attributes) and "cfg_attr" in attributes:
                raise ConfigError(
                    f"{source.path}: cannot tell where the files of `mod {token['module']}` lie, "
                    "because `cfg_attr` sets its path"
                )
            scopes.append(scope.inline(token["module"], attributes))
        elif token["mark"] == "{":
            scopes.append(scope)
        elif token["mark"] == "}" and len(scopes) > 1:
            scopes.pop()
        if token["mark"] not in ("[", "]"):
            attributes = ""


class RustFiles:
    """Follows `mod` lines from the targets to every file they compile."""

    def __init__(self, files: Iterable[str]) -> None:
        self.texts = {
            path: Path(path).read_text(encoding="utf-8")
            for path in files
            if path.endswith(".rs") and "{" not in path
        }
        self.declarations: dict[str, list[Module]] = {}

    def follow(self, roots: Iterable[str]) -> None:
        pending = [SourceFile(root, True) for root in roots]
        seen: set[SourceFile] = set()
        while pending:
            source = pending.pop()
            text = self.texts.get(source.path, "")
            if source in seen or not RUST_MODULE.search(text):
                continue
            seen.add(source)
            for module in modules_of(source, text):
                if module.file.path in self.texts:
                    self.declarations.setdefault(module.file.path, []).append(module)
                    pending.append(module.file)


def target_of(package: str, manifest: dict, file: str) -> dict | None:
    """The target table whose root file is `file`, `{}` for a target Cargo finds by itself."""
    relative = os.path.relpath(file, package)
    defaults = {"lib": "src/lib.rs"}
    for target in targets(manifest):
        name = target.get("name", "")
        automatic = {
            f"tests/{name}.rs",
            f"tests/{name}/main.rs",
            f"src/bin/{name}.rs",
            f"examples/{name}.rs",
        }
        if relative == target.get("path") or ("path" not in target and relative in automatic):
            return target
    if relative in (*defaults.values(), "src/main.rs"):
        return manifest.get("lib", {}) if relative == "src/lib.rs" else {}
    if matches(relative, ["src/bin/*.rs", "src/bin/*/main.rs", "examples/*.rs"]):
        return {}
    discovers_tests = manifest["package"].get("autotests", True)
    if discovers_tests and matches(relative, ["tests/*.rs", "tests/*/main.rs"]):
        return {}
    return None


Owner = tuple[Workspace, str]


class RustInventory:
    def __init__(self, workspaces: list[Workspace], rust: RustFiles) -> None:
        self.workspaces = workspaces
        self.rust = rust
        rust.follow(filter(self.is_target, rust.texts))

    def is_target(self, file: str) -> bool:
        manifest = nearest(file, "Cargo.toml")
        package = PurePosixPath(manifest).parent.as_posix() if manifest else ""
        return any(
            file in workspace.named_targets
            or (
                package in workspace.packages
                and target_of(package, workspace.packages[package], file) is not None
            )
            for workspace in self.workspaces
        )

    def owners(self, file: str, seen: frozenset[str] = frozenset()) -> list[Owner]:
        """Every workspace entry that can compile the file, with the file's package there."""
        owners = [
            (workspace, workspace.named_targets[file])
            for workspace in self.workspaces
            if file in workspace.named_targets
        ]
        manifest = nearest(file, "Cargo.toml")
        package = PurePosixPath(manifest).parent.as_posix() if manifest else ""
        owners += [
            (workspace, package)
            for workspace in self.workspaces
            if package in workspace.packages and file not in workspace.named_targets
        ]
        for module in self.rust.declarations.get(file, []):
            if module.declared_in in seen | {file}:
                continue
            known = [workspace for workspace, _ in owners]
            found = self.owners(module.declared_in, seen | {file})
            owners += [owner for owner in found if owner[0] not in known]
        return owners

    def not_compiled(
        self, file: str, owner: Owner, seen: frozenset[str] = frozenset()
    ) -> str | None:
        """Why the test run of `owner` leaves the file out, or None."""
        workspace, package = owner
        for expression in CFG.findall(self.rust.texts[file].partition("\nuse ")[0]):
            if f"#![cfg({expression})]" in self.rust.texts[file]:
                reason = self.disabled(workspace, package, expression)
                if reason:
                    return reason
        target = target_of(package, workspace.packages[package], file)
        if target is not None:
            if target.get("test") is False:
                return "its Cargo target sets `test = false`"
            missing = [
                feature
                for feature in target.get("required-features", [])
                if not workspace.has_feature(package, feature)
            ]
            return f"the run leaves off its required feature `{missing[0]}`" if missing else None
        reasons = []
        for module in self.rust.declarations.get(file, []):
            if module.declared_in in seen or module.declared_in == file:
                continue
            reason = next(
                filter(
                    None,
                    (
                        self.disabled(workspace, package, expression)
                        for expression in CFG.findall(module.attributes)
                    ),
                ),
                None,
            ) or self.declaring_file_not_compiled(module.declared_in, workspace, seen | {file})
            if reason is None:
                return None
            reasons.append(reason)
        return reasons[0] if reasons else "no Cargo target and no `mod` line includes it"

    def declaring_file_not_compiled(
        self, file: str, workspace: Workspace, seen: frozenset[str]
    ) -> str | None:
        owner = next((owner for owner in self.owners(file) if owner[0] is workspace), None)
        if owner is None:
            return "another [[rust]] workspace compiles the file that declares it"
        return self.not_compiled(file, owner, seen)

    def disabled(self, workspace: Workspace, package: str, expression: str) -> str | None:
        holds = cfg_holds(expression, lambda feature: workspace.has_feature(package, feature))
        return f"the run leaves `cfg({expression})` off" if holds is False else None


@dataclass
class Inventory:
    steps: dict[str, str] = field(default_factory=dict)
    skipped: dict[str, str] = field(default_factory=dict)
    orphans: dict[str, str] = field(default_factory=dict)
    errors: list[str] = field(default_factory=list)


def is_test(path: str, rust: RustFiles) -> bool:
    if path.endswith(".rs"):
        return bool(RUST_TEST.search(rust.texts.get(path, "")))
    return TEST_NAME.fullmatch(PurePosixPath(path).name) is not None


def no_entry(path: str) -> str:
    if path.endswith(".rs"):
        return "no [[rust]] workspace contains its package"
    return "no entry names a step for it"


def rust_verdicts(
    gate: Gate, inventory: RustInventory, path: str
) -> Iterator[tuple[str, str | None]]:
    for owner in inventory.owners(path):
        run = owner[0].run
        reason = inventory.not_compiled(path, owner) or missing_evidence(
            gate, run.step, run.evidence, path, run.manifest
        )
        if reason is None and RUST_IGNORED.search(inventory.rust.texts[path]):
            if run.ignored:
                reason = missing_evidence(gate, run.step, run.ignored, path, run.manifest)
            else:
                reason = f"step `{run.step}` does not run its `#[ignore]` tests"
        yield run.step, reason


def take_inventory(config: Config, gate: Gate, files: list[str]) -> Inventory:
    rust = RustFiles(files)
    workspaces = [Workspace(run, files) for run in config.rust if Path(run.manifest).is_file()]
    rust_inventory = RustInventory(workspaces, rust)
    result = Inventory()
    unused = {id(entry): entry for entry in config.not_run if not entry.optional}
    for path in (path for path in files if is_test(path, rust)):
        verdicts = list(rust_verdicts(gate, rust_inventory, path)) if path in rust.texts else []
        for run in config.runs:
            if matches(path, run.files) and not matches(path, run.exclude):
                verdicts.append((run.step, missing_evidence(gate, run.step, run.evidence, path)))
        waiver = next((entry for entry in config.not_run if matches(path, entry.files)), None)
        step = next((step for step, reason in verdicts if reason is None), None)
        if step is not None:
            result.steps[path] = step
        elif waiver is not None:
            unused.pop(id(waiver), None)
            result.skipped[path] = waiver.reason
        else:
            reasons = [reason for _, reason in verdicts if reason]
            result.orphans[path] = "; ".join(reasons) or no_entry(path)
    for entry in config.not_run:
        if not entry.reason.strip():
            result.errors.append(f"[[not_run]] for {', '.join(entry.files)} gives no reason")
    for entry in unused.values():
        result.errors.append(
            f"[[not_run]] for {', '.join(entry.files)} matches no test file that a step leaves out"
        )
    return result


def take_readers(config: Config, gate: Gate, result: Inventory, files: list[str]) -> Readers:
    manifest = Path(MANIFEST)
    settings = tomllib.loads(manifest.read_text(encoding="utf-8")) if manifest.is_file() else {}
    view = GateView(gate.listing, gate.code, result.steps, frozenset(config.gate))
    return find_readers(settings, view, joined_code, files, config.not_read)


def report_readers(readers: Readers) -> int:
    for path in readers.untraced:
        print(f"test-inventory: {path} names a replaced folder, and no step was found that runs it")
    for problem in (*readers.findings, *readers.errors):
        print(f"test-inventory: {problem}", file=sys.stderr)
    return 1 if readers.findings or readers.errors else 0


def report(result: Inventory, listing: bool) -> int:
    if listing:
        for path, step in sorted(result.steps.items()):
            print(f"{path} {step}")
    for path, reason in sorted(result.skipped.items()):
        print(f"test-inventory: no step runs {path}: {reason}")
    for path, reason in sorted(result.orphans.items()):
        print(f"test-inventory: orphan {path}: {reason}", file=sys.stderr)
    for error in result.errors:
        print(f"test-inventory: {error}", file=sys.stderr)
    note(f"checked {len(result.steps)} test files")
    for reason in sorted(set(result.skipped.values())):
        count = list(result.skipped.values()).count(reason)
        note(f"skipped {count} {reason}")
    print(
        f"test-inventory: {len(result.steps)} test files run in the gate, "
        f"{len(result.skipped)} listed as not run, {len(result.orphans)} orphans"
    )
    return 1 if result.orphans or result.errors else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", action="append", help="default: " + " and ".join(CONFIGS))
    parser.add_argument("--list", action="store_true", help="print each file with its step")
    arguments = parser.parse_args()
    config = Config()
    try:
        for path in arguments.config or filter(lambda path: Path(path).is_file(), CONFIGS):
            config.read(path)
        if not config.gate:
            raise ConfigError("`gate` names no gate script")
        gate = Gate(config.gate)
        files = repository_files(["*"])
        result = take_inventory(config, gate, files)
        readers = take_readers(config, gate, result, files)
    except ConfigError as error:
        print(f"test-inventory: {error}", file=sys.stderr)
        return 2
    return max(report(result, arguments.list), report_readers(readers))


if __name__ == "__main__":
    sys.exit(main())
