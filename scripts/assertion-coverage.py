#!/usr/bin/env python3
"""Checks runtime assertion coverage from the JSONL files test processes wrote.

Usage: scripts/assertion-coverage.py OUTPUT_DIR [--root DIR] [--package NAME ...]

Every test process writes its `always!`, `sometimes!`, `reachable!` and `unreachable!` outcomes to
`OUTPUT_DIR/assertions-<pid>.jsonl` (`BAUKIT_ASSERT_OUTPUT` in baukit-trace). This script fails
when a `sometimes!` or `reachable!` declared under `rust/crates/<crate>/src`, outside the
`#[cfg(test)]` tail of a file, never held in any process. `--package` limits the declarations to the
crates an affected run tested. It runs no tests. Failed `always!` and `unreachable!` calls are left
to `baukit_test::assertions::check()`, so a test may provoke one on purpose.
"""

from __future__ import annotations

import argparse
import json
import sys
from dataclasses import dataclass
from pathlib import Path

from step_count import note

COVERAGE_KINDS = ("sometimes", "reachable")
TEST_MODULE = "#[cfg(test)]"
ID_ARGUMENT = {"always": 1, "sometimes": 1, "reachable": 0, "unreachable": 0}
OPENERS = "([{"
CLOSERS = ")]}"


@dataclass(frozen=True)
class Declaration:
    kind: str
    id: str
    location: str


@dataclass(frozen=True)
class Outcome:
    kind: str
    id: str
    passed: bool
    location: str


def _skip_string(text: str, start: int) -> int:
    index = start + 1
    while index < len(text) and text[index] != '"':
        index += 2 if text[index] == "\\" else 1
    return index + 1


def _skip_line_comment(text: str, start: int) -> int:
    end = text.find("\n", start)
    return len(text) if end == -1 else end


def top_level_arguments(text: str, start: int) -> list[str] | None:
    """Splits the macro arguments that open at `text[start] == "("` at depth-zero commas."""
    arguments: list[str] = []
    depth = 0
    index = start
    piece_start = start + 1
    while index < len(text):
        character = text[index]
        if character == '"':
            index = _skip_string(text, index)
            continue
        if text.startswith("//", index):
            index = _skip_line_comment(text, index)
            continue
        if character in OPENERS:
            depth += 1
        elif character in CLOSERS:
            depth -= 1
            if depth == 0:
                arguments.append(text[piece_start:index].strip())
                return arguments
        elif character == "," and depth == 1:
            arguments.append(text[piece_start:index].strip())
            piece_start = index + 1
        index += 1
    return None


def _string_literal(argument: str) -> str | None:
    if len(argument) < len('""') or not argument.startswith('"') or not argument.endswith('"'):
        return None
    return json.loads(argument)


def _code_positions(text: str, kind: str) -> list[int]:
    needle = f"{kind}!"
    positions = []
    index = 0
    while (index := text.find(needle, index)) != -1:
        line_start = text.rfind("\n", 0, index) + 1
        before = text[index - 1] if index > 0 else " "
        in_comment = text[line_start:index].lstrip().startswith("//")
        if not in_comment and not (before.isalnum() or before in "_:"):
            positions.append(index)
        index += len(needle)
    return positions


def declarations_in(path: Path, text: str) -> list[Declaration]:
    text = text.split(TEST_MODULE, 1)[0]
    found = []
    for kind in COVERAGE_KINDS:
        for position in _code_positions(text, kind):
            opening = text.find("(", position)
            arguments = top_level_arguments(text, opening) if opening != -1 else None
            index = ID_ARGUMENT[kind]
            if arguments is None or len(arguments) <= index:
                continue
            literal = _string_literal(arguments[index])
            if literal is None:
                continue
            line = text.count("\n", 0, position) + 1
            found.append(Declaration(kind, literal, f"{path}:{line}"))
    return found


def declarations(root: Path, packages: list[str]) -> list[Declaration]:
    crates = root / "rust" / "crates"
    selected = [crates / name for name in packages] if packages else sorted(crates.iterdir())
    found = []
    for crate in selected:
        for path in sorted((crate / "src").rglob("*.rs")):
            relative = path.relative_to(root)
            found.extend(declarations_in(relative, path.read_text(encoding="utf-8")))
    return found


def outcomes(output: Path) -> list[Outcome]:
    found = []
    for path in sorted(output.glob("assertions-*.jsonl")):
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
            if not line.strip():
                continue
            record = json.loads(line)
            found.append(
                Outcome(
                    kind=record["kind"],
                    id=record["id"],
                    passed=bool(record["passed"]),
                    location=f"{record['file']}:{record['line']} ({path.name}:{number})",
                )
            )
    return found


def problems(declared: list[Declaration], seen: list[Outcome]) -> list[str]:
    found = []
    held = {(outcome.kind, outcome.id) for outcome in seen if outcome.passed}
    for declaration in declared:
        if (declaration.kind, declaration.id) not in held:
            found.append(
                f'{declaration.kind}!("{declaration.id}") at {declaration.location} '
                "never held in any test process"
            )
    return found


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("output", type=Path)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--package", action="append", default=[])
    arguments = parser.parse_args(argv)

    declared = declarations(arguments.root, arguments.package)
    if not arguments.output.is_dir():
        if declared:
            print(
                f"assertion-coverage: {arguments.output} does not exist; run rust-tests first",
                file=sys.stderr,
            )
            return 1
        seen: list[Outcome] = []
    else:
        seen = outcomes(arguments.output)
    found = problems(declared, seen)
    for problem in found:
        print(f"assertion-coverage: {problem}", file=sys.stderr)
    if found:
        return 1
    note(f"checked {len(declared)} assertion declarations")
    print(
        f"assertion-coverage: {len(declared)} sometimes!/reachable! declarations held, "
        f"{len(seen)} outcomes read"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
