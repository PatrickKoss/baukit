#!/usr/bin/env python3
"""Replays `--affected` selection over first-parent merges and prints the full-gate rate.

Each merge is compared with its first parent and passed through the gate engine's own
`select` and `plan`, with the current `scripts/ci-gate.toml` and step table.
"""

from __future__ import annotations

import argparse
import importlib.util
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from types import ModuleType

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
GATE_PY = ROOT / "templates/common/__strict__/scripts/gate.py"
SETTINGS = ROOT / "scripts/ci-gate.toml"
GATE_SCRIPT = ROOT / "scripts/ci-gate.sh"
SHOWN_REASONS = 15


@dataclass(frozen=True)
class Merge:
    commit: str
    subject: str
    changed: list[str]


@dataclass(frozen=True)
class MergeResult:
    commit: str
    subject: str
    full: bool
    causes: tuple[str, ...]
    steps: int


def load_gate() -> ModuleType:
    sys.path.insert(0, str(ROOT / "templates/common/scripts"))
    sys.path.insert(0, str(GATE_PY.parent))
    spec = importlib.util.spec_from_file_location("history_gate", GATE_PY)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {GATE_PY}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def git(*arguments: str) -> str:
    return run_process(
        ["git", *arguments], capture_output=True, text=True, check=True, cwd=ROOT
    ).stdout


def merges(ref: str, since: str, until: str | None) -> list[tuple[str, str]]:
    window = [f"--since={since}"] + ([f"--until={until}"] if until else [])
    output = git("log", "--first-parent", "--merges", *window, "--format=%H%x09%s", ref)
    return [
        (commit, subject)
        for commit, _, subject in (line.partition("\t") for line in output.splitlines())
    ]


def changed_files(commit: str) -> list[str]:
    return git("diff", "--name-only", "--no-renames", f"{commit}^1", commit).splitlines()


def cause(reason: str, path: str) -> str:
    return reason.removeprefix(f"{path} ").removesuffix(": full gate")


def evaluate(gate: ModuleType, steps: list, settings: dict, merge: Merge) -> MergeResult:
    affected = settings.get("quality", {}).get("affected", {})
    shared = gate.shared_paths(settings)
    docs_only = gate.docs_only_paths(settings)
    replaces = gate.replacing_globs(settings)
    selection = gate.select(merge.changed, affected, shared, docs_only, replaces)
    causes = []
    if selection.full:
        for path in merge.changed:
            single = gate.select([path], affected, shared, docs_only, replaces)
            if single.full:
                causes.append(cause(single.reasons[0], path))
    planned = gate.plan(steps, selection)
    selected = [item for item in planned if item.step.mode == "selected"]
    return MergeResult(
        merge.commit, merge.subject, selection.full, tuple(sorted(set(causes))), len(selected)
    )


def report(results: list[MergeResult], verbose: bool) -> list[str]:
    total = len(results)
    full = [result for result in results if result.full]
    rate = 100 * len(full) / total if total else 0.0
    lines = [f"merges: {total}", f"full gate: {len(full)} ({rate:.0f}%)"]
    counts = Counter(entry for result in full for entry in result.causes)
    if counts:
        lines.append("escalation causes (merges per cause):")
        lines.extend(f"  {count:4d}  {entry}" for entry, count in counts.most_common(SHOWN_REASONS))
        if len(counts) > SHOWN_REASONS:
            lines.append(f"  ... {len(counts) - SHOWN_REASONS} more")
    if verbose:
        lines.append("merges:")
        lines.extend(
            f"  {result.commit[:10]} {'full' if result.full else f'{result.steps:2d} selected'}"
            f"  {result.subject}"
            for result in results
        )
    return lines


def parse_arguments(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--since", required=True, help="first merge date, as git log --since")
    parser.add_argument("--until", help="last merge date, as git log --until")
    parser.add_argument("--ref", default="origin/main", help="branch whose merges to replay")
    parser.add_argument("--verbose", action="store_true", help="print one line per merge")
    return parser.parse_args(argv)


def main(argv: list[str]) -> int:
    arguments = parse_arguments(argv)
    gate = load_gate()
    steps = gate.parse_steps(
        run_process(
            ["sh", str(GATE_SCRIPT), "--list-steps"],
            capture_output=True,
            text=True,
            check=True,
            cwd=ROOT,
        ).stdout
    )
    settings = gate.load_settings(SETTINGS)
    results = [
        evaluate(gate, steps, settings, Merge(commit, subject, changed_files(commit)))
        for commit, subject in merges(arguments.ref, arguments.since, arguments.until)
    ]
    print("\n".join(report(results, arguments.verbose)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
