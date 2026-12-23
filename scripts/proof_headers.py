"""Parse the doc header of a proof and find the code it guards.

A proof is a `#[kani::proof]` harness, or a function whose doc comment has a paragraph that starts
with a plan id such as `K-01`, `V-02` or `P-03`. A fuzz target puts the same header in the `//!`
docs of its file. The header has these lines, each on one physical line:

    Guards: crate_name::module::function
    Mutant: FILE: `old text` -> `new text`

`Guards:` names the production function, or `Type::method`, that the proof runs. Several lines name
several functions. `Mutant:` names one textual change the proof must catch. FILE is relative to the
Rust tree (`--root`). `old text` occurs exactly once in the guarded functions of FILE, comments
aside. Neither text contains a backtick.
"""

from __future__ import annotations

import re
import tomllib
from dataclasses import dataclass
from functools import cache
from pathlib import Path

CRATE_PATH_DEPTH = 2
SKIPPED_DIRECTORIES = {"target", "node_modules"}
PROOF_ATTRIBUTE = re.compile(r"^\s*#\[kani::proof(?:_for_contract\([^)]*\))?\]")
ATTRIBUTE = re.compile(r"^\s*#\[")
DOC_LINE = re.compile(r"^\s*///(?!/)\s?(?P<text>.*)$")
MODULE_DOC_LINE = re.compile(r"^\s*//!\s?(?P<text>.*)$")
QUALIFIERS = r"(?:(?:default|const|async|unsafe|open|closed|spec|proof|exec|broadcast)\s+)*"
FUNCTION = re.compile(rf"^\s*(?:pub(?:\([^)]*\))?\s+)?{QUALIFIERS}fn\s+(?P<name>\w+)")
FUZZ_TARGET = re.compile(r"^\s*(?:libfuzzer_sys::)?fuzz_target!", re.MULTILINE)
BOUNDS = re.compile(r"\bBounds:\s*(?P<bounds>.+)$")
PLAN_ID = re.compile(r"^(?P<id>[KVP]-\d{2,})\b")
DIRECTIVE = re.compile(r"\b(?:Guards?|Mutants?):")
GUARDS = re.compile(r"^Guards: (?P<path>[A-Za-z_]\w*(?:::[A-Za-z_]\w*)+)$")
MUTANT = re.compile(r"^Mutant: (?P<file>[^\s:`]+\.rs): `(?P<old>[^`]+)` -> `(?P<new>[^`]*)`$")
CONTAINER = re.compile(
    r"^[ \t]*(?:pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?(?P<kind>impl|trait|mod)\b(?P<head>[^{;]*)\{",
    re.MULTILINE,
)
TOKEN = re.compile(
    r"""(?P<line>//[^\n]*)
    |(?P<block>/\*)
    |(?P<raw>\b(?:b|c)?r(?P<hashes>\#*)".*?"(?P=hashes))
    |(?P<string>"(?:\\.|[^"\\])*")
    |(?P<char>'(?:\\(?:u\{[^}]*\}|x..|.)|[^\\'\n])')""",
    re.VERBOSE | re.DOTALL,
)
BLOCK_EDGE = re.compile(r"/\*|\*/")


@dataclass(frozen=True)
class Mutant:
    file: str
    old: str
    new: str
    config: str | None = None


@dataclass(frozen=True)
class Proof:
    crate: str
    path: Path
    name: str
    plan_id: str | None
    bounds: str | None
    guards: tuple[str, ...]
    mutants: tuple[Mutant, ...]
    malformed: tuple[str, ...]
    is_kani: bool


@dataclass(frozen=True)
class Span:
    path: Path
    start: int
    end: int


@dataclass(frozen=True)
class Source:
    """`text` has comments blanked, `code` string and char literals too. Offsets match the file."""

    text: str
    code: str


def _blank(piece: str) -> str:
    return re.sub(r"[^\n]", " ", piece)


def _block_comment_end(source: str, start: int) -> int:
    depth = 0
    for edge in BLOCK_EDGE.finditer(source, start):
        depth += 1 if edge.group() == "/*" else -1
        if depth == 0:
            return edge.end()
    return len(source)


@cache
def scan(source: str) -> Source:
    text: list[str] = []
    code: list[str] = []
    cursor = 0
    while token := TOKEN.search(source, cursor):
        is_comment = token.lastgroup in {"line", "block"}
        end = _block_comment_end(source, token.start()) if token["block"] else token.end()
        plain, piece = source[cursor : token.start()], source[token.start() : end]
        text += [plain, _blank(piece) if is_comment else piece]
        code += [plain, _blank(piece)]
        cursor = end
    return Source("".join([*text, source[cursor:]]), "".join([*code, source[cursor:]]))


def scan_file(path: Path) -> Source:
    return scan(path.read_text(encoding="utf-8"))


def rust_files(root: Path) -> list[Path]:
    return [
        path
        for path in sorted(root.rglob("*.rs"))
        if not SKIPPED_DIRECTORIES.intersection(path.relative_to(root).parts)
    ]


def crate_of(path: Path, root: Path) -> str:
    parts = path.relative_to(root).parts
    if len(parts) > CRATE_PATH_DEPTH and parts[0] == "crates":
        return parts[1]
    return parts[0]


def _plan_id(docs: list[str]) -> str | None:
    for previous, line in zip(["", *docs], docs, strict=False):
        if not previous and (found := PLAN_ID.match(line)):
            return found.group("id")
    return None


def _proof(path: Path, root: Path, name: str, docs: list[str], is_kani: bool) -> Proof:
    directives = [line for line in docs if DIRECTIVE.search(line)]
    prose = " ".join(line for line in docs if line not in directives)
    guards = [found["path"] for line in directives if (found := GUARDS.match(line))]
    mutants = [Mutant(**found.groupdict()) for line in directives if (found := MUTANT.match(line))]
    bounds = BOUNDS.search(prose)
    return Proof(
        crate_of(path, root),
        path,
        name,
        _plan_id(docs),
        bounds.group("bounds").strip() if bounds else None,
        tuple(guards),
        tuple(mutants),
        tuple(line for line in directives if not GUARDS.match(line) and not MUTANT.match(line)),
        is_kani,
    )


def _attribute_end(code: list[str], index: int) -> int:
    depth = 0
    for cursor in range(index, len(code)):
        depth += code[cursor].count("[") - code[cursor].count("]")
        if depth <= 0:
            return cursor + 1
    return len(code)


def _item(
    lines: list[str], text: list[str], code: list[str], index: int
) -> tuple[int, list[str], bool]:
    """Read the docs and attributes from `index` on. Returns the line of the item below them."""
    docs: list[str] = []
    is_kani = False
    while index < len(lines):
        if ATTRIBUTE.match(code[index]):
            is_kani = is_kani or bool(PROOF_ATTRIBUTE.match(code[index]))
            index = _attribute_end(code, index)
            continue
        if text[index].strip():
            break
        if doc := DOC_LINE.match(lines[index]):
            docs.append(doc.group("text").strip())
        index += 1
    return index, docs, is_kani


def _module_docs(lines: list[str]) -> list[str]:
    return [found["text"].strip() for line in lines if (found := MODULE_DOC_LINE.match(line))]


def proofs_in(path: Path, root: Path) -> tuple[list[Proof], list[str]]:
    """The proofs of one file, and an error for every plan id that is not on a proof."""
    lines = path.read_text(encoding="utf-8").split("\n")
    source = scan_file(path)
    proofs: list[Proof] = []
    errors: list[str] = []
    module_docs = _module_docs(lines)
    if plan_id := _plan_id(module_docs):
        if FUZZ_TARGET.search(source.code):
            proofs.append(_proof(path, root, path.stem, module_docs, is_kani=False))
        else:
            errors.append(f"{path}: {plan_id} is claimed in `//!` docs, put it on the test")
    text, code = source.text.split("\n"), source.code.split("\n")
    index = 0
    while index < len(lines):
        index, docs, is_kani = _item(lines, text, code, index)
        plan_id = _plan_id(docs)
        function = FUNCTION.match(lines[index]) if index < len(lines) else None
        if function and (is_kani or plan_id):
            proofs.append(_proof(path, root, function["name"], docs, is_kani))
        elif any(DIRECTIVE.search(line) for line in docs):
            errors.append(f"{path}:{index + 1}: proof header without a plan id on a function")
        elif plan_id:
            errors.append(
                f"{path}:{index + 1}: {plan_id} is claimed on an item that is no function"
            )
        index += 1
    return proofs, errors


def collect(root: Path) -> tuple[list[Proof], list[str]]:
    proofs: list[Proof] = []
    errors: list[str] = []
    for path in rust_files(root):
        found, misplaced = proofs_in(path, root)
        proofs += found
        errors += misplaced
    return proofs, errors


@cache
def _crate_sources(root: Path) -> dict[str, Path]:
    sources = {}
    for manifest in root.rglob("Cargo.toml"):
        if SKIPPED_DIRECTORIES.intersection(manifest.relative_to(root).parts):
            continue
        package = tomllib.loads(manifest.read_text(encoding="utf-8")).get("package")
        if package:
            sources[package["name"].replace("-", "_")] = manifest.parent / "src"
    return sources


def _module_file(source: Path, modules: list[str]) -> Path | None:
    base = source.joinpath(*modules)
    names = ("lib.rs", "main.rs") if not modules else ("mod.rs",)
    candidates = [base / name for name in names]
    if modules:
        candidates.append(base.with_suffix(".rs"))
    return next((path for path in candidates if path.is_file()), None)


def _closing_brace(code: str, opening: int) -> int:
    depth = 0
    for brace in re.finditer(r"[{}]", code[opening:]):
        depth += 1 if brace.group() == "{" else -1
        if depth == 0:
            return opening + brace.end()
    return len(code)


def _container_name(kind: str, head: str) -> str:
    """`impl<T> Trait for path::Type<T> where ..` has the name `Type`."""
    head = re.split(r"\bwhere\b", head, maxsplit=1)[0].replace("->", "")
    while (flat := re.sub(r"<[^<>]*>", "", head)) != head:
        head = flat
    if kind == "impl":
        head = re.split(r"\bfor\b", head)[-1].strip()
        return head.rsplit("::", 1)[-1]
    return head.split(":")[0].strip()


def _containers(code: str, name: str) -> list[tuple[int, int]]:
    return [
        (found.end(), _closing_brace(code, found.end() - 1) - 1)
        for found in CONTAINER.finditer(code)
        if _container_name(found["kind"], found["head"]) == name
    ]


def _body_start(code: str, start: int) -> int | None:
    """The opening brace of the function at `start`, or None for a declaration without a body."""
    depth = 0
    for mark in re.finditer(r"[()\[\]{;]", code[start:]):
        if mark.group() in "([":
            depth += 1
        elif mark.group() in ")]":
            depth -= 1
        elif depth == 0:
            return start + mark.start() if mark.group() == "{" else None
    return None


def _functions(path: Path, name: str, start: int, end: int) -> list[Span]:
    """Functions called `name` directly in `start..end`, not in a nested module or function."""
    code = scan_file(path).code
    spans = []
    for found in re.finditer(rf"\bfn\s+{name}\b", code[start:end]):
        between = code[start : start + found.start()]
        body = _body_start(code, start + found.start())
        if body is not None and between.count("{") == between.count("}"):
            spans.append(Span(path, start + found.start(), _closing_brace(code, body)))
    return spans


def resolve(guard: str, root: Path) -> list[Span]:
    """Every function that `guard` names. A method can have one span per impl block."""
    crate, *modules, name = guard.split("::")
    source = _crate_sources(root).get(crate)
    if source is None:
        return []
    if path := _module_file(source, modules):
        return _functions(path, name, 0, len(scan_file(path).code))
    path = _module_file(source, modules[:-1])
    if path is None:
        return []
    blocks = _containers(scan_file(path).code, modules[-1])
    return [span for start, end in blocks for span in _functions(path, name, start, end)]


def locate(mutant: Mutant, guards: tuple[str, ...], root: Path) -> list[int]:
    """Offsets of `mutant.old` inside the guarded functions of `mutant.file`."""
    path = root / mutant.file
    spans = {span for guard in guards for span in resolve(guard, root) if span.path == path}
    offsets = set()
    for span in spans:
        text = scan_file(path).text[span.start : span.end]
        overlapping = re.finditer(f"(?={re.escape(mutant.old)})", text)
        offsets.update(span.start + found.start() for found in overlapping)
    return sorted(offsets)


def _mutant_error(mutant: Mutant, proof: Proof, root: Path) -> str | None:
    if mutant.old == mutant.new:
        return f"mutant `{mutant.old}` changes nothing"
    count = len(locate(mutant, proof.guards, root))
    if count == 1:
        return None
    return f"mutant text `{mutant.old}` occurs {count} times in the guarded code of {mutant.file}"


def header_errors(proof: Proof, root: Path) -> list[str]:
    errors = [f"malformed header line `{line}`" for line in proof.malformed]
    if proof.is_kani and proof.bounds is None:
        errors.append("no `Bounds:` doc line")
    if not proof.guards:
        errors.append("no `Guards:` doc line")
    if not proof.mutants:
        errors.append("no `Mutant:` doc line")
    errors += [
        f"`Guards: {guard}` names no function" for guard in proof.guards if not resolve(guard, root)
    ]
    errors += [error for mutant in proof.mutants if (error := _mutant_error(mutant, proof, root))]
    return [f"{proof.path}: {proof.name}: {error}" for error in errors]


ARTIFACT_PLAN_ID = re.compile(r"^(?P<id>[MS]-\d{2,})\b")
ARTIFACT_GUARDS = re.compile(r"^Guards: (?P<path>[\w.-]+(?:/[\w.-]+)*)$")
ARTIFACT_MUTANT = re.compile(
    r"^Mutant: (?P<file>[\w.-]+(?:/[\w.-]+)*): `(?P<old>[^`]+)` -> `(?P<new>[^`]*)`"
    r"(?: with (?P<config>[\w.-]+))?$"
)
TLA_COMMENT = re.compile(r"^\s*\\\*\s?(?P<text>.*)$")
DOCSTRING = re.compile(r'\A(?:#[^\n]*\n)*"""(?P<body>.*?)"""', re.DOTALL)
SMT_DIRECTORY = "deploy/platform/lint/policy-smt"
MODELS_DIRECTORY = "models"
MODEL_LIBRARY = "lib"
DECLARES_VARIABLES = re.compile(r"^\s*VARIABLES?\b", re.MULTILINE)
NAME = r"[A-Za-z_]\w*"
NAMES = rf"{NAME}(?:, {NAME})*"
LABEL = r'"[^"]*[^"\s][^"]*"'
DOES, OWNS = rf" does {NAMES}", rf" owns {NAMES}"
MODEL_DIRECTIVE = re.compile(
    r"^(?:Actors?|Stores?|Ghosts?|Hides?|States?|Scenarios?|Omits?|Omitted):"
)
OMITS = re.compile(rf"^Omits: (?P<path>[\w.-]+(?:/[\w.-]+)*)::(?P<function>{NAME}) \([^\s)].*\)$")
MODEL_LINES = (
    re.compile(rf"^Actor: {NAME}(?: in {NAME})? {LABEL}(?:{DOES}(?:{OWNS})?|{OWNS}(?:{DOES})?)$"),
    re.compile(rf"^Store: {NAME} {LABEL}(?: table {NAMES})? has {NAMES}$"),
    re.compile(rf"^(?:Ghost|Hide): {NAMES}$"),
    re.compile(rf"^States: {NAME}(?: = \S.*|\[(?P<key>{NAME})\] for (?P=key) in {NAME})?$"),
    re.compile(rf"^Scenario: {NAME} {LABEL}(?: with [\w.-]+)?(?: via {NAMES})?: \S.*$"),
    OMITS,
)


@dataclass(frozen=True)
class Omission:
    """A function of the guarded protocol that the model leaves out on purpose."""

    path: str
    function: str


@dataclass(frozen=True)
class Artifact:
    """A TLA+ model or an SMT check. Its header names the code it guards with repo paths:

    M-01: or S-01: plan id at the start of a comment line of a model, or a docstring line of a check
    Guards: path/to/guarded/file-or-directory
    Mutant: path/to/FILE: `old text` -> `new text` with Config

    `old text` occurs exactly once in FILE, not counting `Mutant:` lines. Only a model may have
    `with Config`. It names the config in the model's directory that catches the mutant, and
    `<Name>` is the default. `MODEL_LINES` is the grammar of the lines that only a model has. It
    covers their syntax, not whether a named variable, action or set exists.
    """

    path: str
    plan_id: str | None
    guards: tuple[str, ...]
    mutants: tuple[Mutant, ...]
    malformed: tuple[str, ...]
    omissions: tuple[Omission, ...]


def _is_model(path: Path) -> bool:
    """`<Name>/<Name>.tla`, or another module that declares variables. Trace specs are no models."""
    if path.name.endswith("Trace.tla") or not path.is_file():
        return False
    is_main = path.stem == path.parent.name
    return is_main or bool(DECLARES_VARIABLES.search(path.read_text(encoding="utf-8")))


def artifact_files(root: Path) -> list[Path]:
    """The models in `models/<Name>/` and the checks in deploy/platform/lint/policy-smt."""
    models = [
        path
        for path in sorted((root / MODELS_DIRECTORY).glob("*/*.tla"))
        if path.parent.name != MODEL_LIBRARY and _is_model(path)
    ]
    checks = [
        path
        for path in sorted((root / SMT_DIRECTORY).glob("*.py"))
        if not path.name.startswith("test_")
    ]
    return models + checks


def _artifact_lines(path: Path) -> list[str]:
    text = path.read_text(encoding="utf-8")
    if path.suffix == ".tla":
        lines = text.split("\n")
        return [found["text"].strip() for line in lines if (found := TLA_COMMENT.match(line))]
    docstring = DOCSTRING.match(text)
    return [line.strip() for line in docstring["body"].split("\n")] if docstring else []


def artifact(path: Path, root: Path) -> Artifact:
    lines = _artifact_lines(path)
    model_lines = [line for line in lines if path.suffix == ".tla" and MODEL_DIRECTIVE.match(line)]
    directives = [line for line in lines if DIRECTIVE.search(line) and line not in model_lines]
    plan_ids = [found["id"] for line in lines if (found := ARTIFACT_PLAN_ID.match(line))]
    guards = [found["path"] for line in directives if (found := ARTIFACT_GUARDS.match(line))]
    mutants = [
        Mutant(**found.groupdict()) for line in directives if (found := ARTIFACT_MUTANT.match(line))
    ]
    grammar = (ARTIFACT_GUARDS, ARTIFACT_MUTANT)
    malformed = [
        line
        for line in lines
        if (line in directives and not any(kind.match(line) for kind in grammar))
        or (line in model_lines and not any(kind.match(line) for kind in MODEL_LINES))
    ]
    omissions = [
        Omission(**found.groupdict()) for line in model_lines if (found := OMITS.match(line))
    ]
    return Artifact(
        path.relative_to(root).as_posix(),
        plan_ids[0] if plan_ids else None,
        tuple(guards),
        tuple(mutants),
        tuple(malformed),
        tuple(omissions),
    )


def collect_artifacts(root: Path) -> list[Artifact]:
    return [artifact(path, root) for path in artifact_files(root)]


def locate_in_artifact(mutant: Mutant, text: str) -> list[int]:
    """The offsets of the old text, `Mutant:` lines not counted."""
    offsets = [found.start() for found in re.finditer(re.escape(mutant.old), text)]
    return [
        offset
        for offset in offsets
        if "Mutant: " not in text[text.rfind("\n", 0, offset) + 1 :].split("\n", 1)[0]
    ]


def _artifact_mutant_error(mutant: Mutant, root: Path) -> str | None:
    if mutant.old == mutant.new:
        return f"mutant `{mutant.old}` changes nothing"
    path = root / mutant.file
    if not path.is_file():
        return f"`Mutant: {mutant.file}` names no file"
    count = len(locate_in_artifact(mutant, path.read_text(encoding="utf-8")))
    if count == 1:
        return None
    return f"mutant text `{mutant.old}` occurs {count} times in {mutant.file}"


def _config_error(config: str, path: str, root: Path) -> str | None:
    if path.endswith(".tla") and (root / path).with_name(f"{config}.cfg").is_file():
        return None
    return f"`with {config}` names no config of the model"


def _omission_error(omission: Omission, root: Path) -> str | None:
    named = f"`Omits: {omission.path}::{omission.function}`"
    path = root / omission.path
    if not path.is_file():
        return f"{named} names no file"
    if path.suffix == ".rs":
        is_defined = re.search(rf"\bfn\s+{omission.function}\b", scan_file(path).code)
    else:
        is_defined = re.search(rf"\b{omission.function}\b", path.read_text(encoding="utf-8"))
    return None if is_defined else f"{named} names no function"


def artifact_errors(found: Artifact, root: Path) -> list[str]:
    errors = [f"malformed header line `{line}`" for line in found.malformed]
    if found.plan_id is None:
        errors.append("no plan id such as M-01 or S-01")
    if not found.guards:
        errors.append("no `Guards:` line")
    if not found.mutants:
        errors.append("no `Mutant:` line")
    errors += [
        f"`Guards: {guard}` names no file" for guard in found.guards if not (root / guard).exists()
    ]
    errors += [error for mutant in found.mutants if (error := _artifact_mutant_error(mutant, root))]
    errors += [
        error
        for mutant in found.mutants
        if mutant.config and (error := _config_error(mutant.config, found.path, root))
    ]
    errors += [error for omitted in found.omissions if (error := _omission_error(omitted, root))]
    return [f"{found.path}: {error}" for error in errors]
