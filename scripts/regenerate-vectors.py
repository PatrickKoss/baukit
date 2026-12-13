#!/usr/bin/env python3
"""Regenerate every fixtures/**/generated-v1.json from scripts/vector-generators.toml.

The [[build]] commands run first; a generator command several outputs share runs once.

`--check` also fails when fixtures/ differs from git after regenerating.
"""

from __future__ import annotations

import argparse
import sys
import tomllib
from pathlib import Path

from process_runner import run_process
from step_count import note

ROOT = Path(__file__).resolve().parents[1]
REGISTRY = ROOT / "scripts" / "vector-generators.toml"
GIT_DIFF = ["git", "diff", "--exit-code", "--stat", "--", "fixtures"]
GENERATED_GLOB = "fixtures/**/generated-v1.json"


def registry_errors(generators: list[dict], root: Path) -> list[str]:
    outputs = [generator["output"] for generator in generators]
    on_disk = {path.relative_to(root).as_posix() for path in root.glob(GENERATED_GLOB)}
    errors = [
        f"{output} has more than one generator"
        for output in set(outputs)
        if outputs.count(output) > 1
    ]
    errors += [
        f"{output} has no generator in {REGISTRY.name}" for output in sorted(on_disk - set(outputs))
    ]
    return errors


def resolve(command: list[str], root: Path) -> list[str]:
    """Generators that name a built binary by repo-relative path run it from the repo root."""
    if "/" in command[0]:
        return [str(root / command[0]), *command[1:]]
    return command


def distinct_commands(entries: list[dict]) -> list[list[str]]:
    commands: list[list[str]] = []
    for entry in entries:
        if entry["command"] not in commands:
            commands.append(entry["command"])
    return commands


def run_all(commands: list[list[str]], label: str) -> list[str]:
    errors = []
    for command in commands:
        print(f"regenerate-vectors: {label} {' '.join(command)}", flush=True)
        if run_process(resolve(command, ROOT), cwd=ROOT).returncode != 0:
            errors.append(f"{label} {' '.join(command)} failed")
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check", action="store_true", help="fail when regenerating changes fixtures/"
    )
    args = parser.parse_args(argv)
    registry = tomllib.loads(REGISTRY.read_text(encoding="utf-8"))
    generators = registry.get("generator", [])
    errors = registry_errors(generators, ROOT)
    build_errors = run_all(distinct_commands(registry.get("build", [])), "build")
    errors += build_errors
    if not build_errors:
        errors += run_all(distinct_commands(generators), "generator")
    if not errors and args.check:
        diff = run_process(GIT_DIFF, cwd=ROOT)
        if diff.returncode != 0:
            errors.append("generated vectors differ from the committed fixtures")
    for error in errors:
        print(f"ERROR: {error}", file=sys.stderr)
    note(f"checked {len(generators)} generators")
    print(f"regenerate-vectors: {len(generators)} generators")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
