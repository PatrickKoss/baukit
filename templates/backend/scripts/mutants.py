#!/usr/bin/env python3
"""Run cargo-mutants on the backend workspace.

`diff` mutates the lines changed since BASE (default: the merge base with origin/main). Unless
`--no-budget` is given, it first estimates the run from the per-mutant time the last `full` run
stored in .mutants/timing.json. An estimate over the budget, or no timing file, runs nothing and
prints "deferred to nightly" with `make mutants-diff`, which runs it by hand.

`full` mutates the whole workspace, or one shard of it, and refreshes the timing file.

A survivor is a mutant no test caught; timeouts count as caught. A survivor fails the run when its
file lies under a `kernels/` directory or holds a Kani proof. Every other survivor is listed.

The backend reads files outside its workspace, such as `limits.json` at the repository root, and
cargo-mutants copies only the workspace. So each run copies the repository's tracked and
unignored files into .mutants/tree and mutates that copy in place, with a build directory in
.mutants/target that later runs reuse. The working tree is never mutated.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import sys
import time
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path, PurePosixPath

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
WORKSPACE = "backend"
STATE = Path(".mutants")
TIMING = "timing.json"
BUDGET_SECONDS = 60
CARGO_MUTANTS = "27.1.0"
# cargo-mutants: 0 all caught, 2 missed mutants, 3 timeouts. Survivors are the policy's call.
CARGO_FINISHED = {0, 2, 3}
SURVIVED = "MissedMutant"
KERNELS = "kernels"
PROOF_MARKER = "kani::proof"


@dataclass(frozen=True)
class Survivor:
    path: str
    line: int
    description: str


def estimate_seconds(mutants: int, timing: dict) -> float | None:
    per_mutant = timing.get("seconds_per_mutant")
    return None if per_mutant is None else mutants * per_mutant


def deferral(mutants: int, seconds: float | None, budget: float) -> str | None:
    """Why the diff run waits for the nightly run, or None when it fits the budget."""
    if seconds is None:
        return "no timing from a full run yet"
    if seconds > budget:
        return f"estimate {seconds:.0f} s for {mutants} mutants is over {budget:.0f} s"
    return None


def seconds_per_mutant(outcomes: dict) -> tuple[float, int] | None:
    seconds, mutants = 0.0, 0
    for outcome in outcomes.get("outcomes", []):
        if not isinstance(outcome.get("scenario"), dict):
            continue
        mutants += 1
        seconds += sum(phase.get("duration", 0) for phase in outcome.get("phase_results", []))
    return (seconds / mutants, mutants) if mutants else None


def survivors(outcomes: dict) -> list[Survivor]:
    found = []
    for outcome in outcomes.get("outcomes", []):
        scenario = outcome.get("scenario")
        if not isinstance(scenario, dict) or outcome.get("summary") != SURVIVED:
            continue
        mutant = scenario.get("Mutant", {})
        path = PurePosixPath(WORKSPACE, mutant.get("file", "")).as_posix()
        line = mutant.get("span", {}).get("start", {}).get("line", 0)
        found.append(Survivor(path, line, mutant.get("name", "")))
    return found


def blocks(survivor: Survivor, root: Path) -> bool:
    if KERNELS in PurePosixPath(survivor.path).parts[:-1]:
        return True
    source = root / survivor.path
    return source.is_file() and PROOF_MARKER in source.read_text(encoding="utf-8")


def report(found: list[Survivor], root: Path) -> int:
    blocking = [survivor for survivor in found if blocks(survivor, root)]
    for survivor in found:
        label = "BLOCKS" if survivor in blocking else "survived"
        print(f"{label} {survivor.path}:{survivor.line}: {survivor.description}")
    print(f"mutants: {len(found)} survived, {len(blocking)} in kernel or proof files")
    return 1 if blocking else 0


def git(*args: str) -> str:
    return run_process(["git", *args], cwd=ROOT, capture_output=True, text=True, check=True).stdout


def merge_base(base: str | None) -> str:
    if base:
        return base
    found = run_process(
        ["git", "merge-base", "HEAD", "origin/main"], cwd=ROOT, capture_output=True, text=True
    )
    if found.returncode != 0:
        raise SystemExit("mutants: no merge base with origin/main; pass --base")
    return found.stdout.strip()


def load_timing(state: Path) -> dict:
    path = state / TIMING
    return json.loads(path.read_text()) if path.is_file() else {}


def store_timing(state: Path, measured: tuple[float, int]) -> None:
    state.mkdir(parents=True, exist_ok=True)
    entry = {
        "seconds_per_mutant": measured[0],
        "mutants": measured[1],
        "recorded_at": datetime.now(UTC).isoformat(timespec="seconds"),
    }
    (state / TIMING).write_text(json.dumps(entry, indent=2, sort_keys=True) + "\n")


def copy_repository(tree: Path) -> None:
    listed = git("ls-files", "-z", "--cached", "--others", "--exclude-standard")
    shutil.rmtree(tree, ignore_errors=True)
    for name in filter(None, listed.split("\0")):
        source = ROOT / name
        if not source.is_file():
            continue
        target = tree / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target)


def cargo_mutants(state: Path, output: Path, extra: list[str]) -> tuple[int, dict]:
    tree = state / "tree"
    copy_repository(tree)
    command = ["cargo", "mutants", "--in-place", "--output", str(output), *extra]
    environment = {**os.environ, "CARGO_TARGET_DIR": str(state / "target")}
    status = run_process(command, cwd=tree / WORKSPACE, env=environment).returncode
    if status not in CARGO_FINISHED:
        print(f"mutants: cargo mutants exited {status}", file=sys.stderr)
    path = output / "mutants.out" / "outcomes.json"
    return status, json.loads(path.read_text()) if path.is_file() else {}


def require_cargo_mutants() -> None:
    found = run_process(["cargo", "mutants", "--version"], capture_output=True, text=True)
    if found.returncode != 0:
        raise SystemExit(
            f"mutants: install it with `cargo install --locked cargo-mutants@{CARGO_MUTANTS}`"
        )


def listed_mutants(diff: Path) -> int:
    command = ["cargo", "mutants", "--list", "--json", "--in-diff", str(diff)]
    result = run_process(command, cwd=ROOT / WORKSPACE, capture_output=True, text=True, check=True)
    return len(json.loads(result.stdout)) if result.stdout.strip() else 0


def diff(arguments: argparse.Namespace) -> int:
    base = merge_base(arguments.base)
    state = ROOT / STATE
    state.mkdir(parents=True, exist_ok=True)
    patch = state / "branch.diff"
    patch.write_text(git("diff", f"--relative={WORKSPACE}", base, "--", WORKSPACE))
    mutants = listed_mutants(patch)
    print(f"mutants: {mutants} in the diff since {base[:12]}")
    if mutants == 0:
        return 0
    seconds = estimate_seconds(mutants, load_timing(state))
    reason = None if arguments.no_budget else deferral(mutants, seconds, arguments.budget)
    if reason:
        print(f"mutants: {reason}; deferred to nightly. Run it by hand: make mutants-diff")
        return 0
    started = time.monotonic()
    status, outcomes = cargo_mutants(state, state / "diff", ["--in-diff", str(patch)])
    print(f"mutants: ran in {time.monotonic() - started:.0f} s")
    if status not in CARGO_FINISHED:
        return 1
    return report(survivors(outcomes), ROOT)


def full(arguments: argparse.Namespace) -> int:
    state = ROOT / STATE
    extra = ["--shard", arguments.shard] if arguments.shard else []
    status, outcomes = cargo_mutants(state, state / "full", extra)
    if measured := seconds_per_mutant(outcomes):
        store_timing(state, measured)
    if status not in CARGO_FINISHED:
        return 1
    return report(survivors(outcomes), ROOT)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    changed = commands.add_parser("diff", help="mutate the lines changed since BASE")
    changed.add_argument("--base", help="defaults to the merge base with origin/main")
    changed.add_argument("--budget", type=float, default=BUDGET_SECONDS)
    changed.add_argument("--no-budget", action="store_true", help="run whatever the estimate")
    changed.set_defaults(handler=diff)
    everything = commands.add_parser("full", help="mutate the whole workspace")
    everything.add_argument("--shard", help="K/N, one of N shards counted from 0")
    everything.set_defaults(handler=full)
    arguments = parser.parse_args(argv)
    require_cargo_mutants()
    return arguments.handler(arguments)


if __name__ == "__main__":
    sys.stdout.reconfigure(line_buffering=True)
    sys.exit(main())
