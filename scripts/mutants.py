#!/usr/bin/env python3
"""Run mutation tests: cargo-mutants for the Cargo workspaces, Stryker for the TypeScript packages.

`rust-diff` and `ts-diff` mutate only the lines changed since BASE. Unless `--no-budget` is given,
they first estimate the run from the per-mutant time the last full run stored in
.ci-gate/mutants/timing.json. An estimate over the budget, or no timing file, runs nothing and
prints "deferred to nightly" with the make target that runs the diff by hand.

`rust-full` and `ts-full` mutate everything and refresh the timing file. cargo-mutants runs in a
copy of the repository under the workspace's target/mutants, because the tests of several crates
read files outside their workspace (fixtures/, models/, templates/). Each shard has its own copy and
build directory, so shards run side by side.

Every run ends with scripts/mutant-survivors.py, which fails on survivors in proof or kernel files.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
BUDGET_SECONDS = 60
RUST_WORKSPACES = ("rust", "cli")
TYPESCRIPT = "typescript"
PACKAGES = Path(TYPESCRIPT, "packages")
# Its own lockfile: Stryker's Babel 8 would otherwise resolve the Babel 7 peers of React Native.
STRYKER_TOOLS = Path(TYPESCRIPT, "tools", "mutation")
STATE = Path(".ci-gate", "mutants")
TIMING = "timing.json"
FULL_SHARDS = 2
# cargo-mutants: 0 all caught, 2 missed mutants, 3 timeouts. Survivors are the policy's call.
CARGO_FINISHED = {0, 2, 3}
TS_SOURCE = re.compile(r"^typescript/packages/(?P<package>[^/]+)/(?P<file>src/.+\.tsx?)$")
TS_SKIPPED = re.compile(r"\.(?:test|browser\.test)\.tsx?$|\.d\.ts$")
HUNK = re.compile(r"^@@ -\S+ \+(?P<start>\d+)(?:,(?P<count>\d+))? @@", re.MULTILINE)


@dataclass(frozen=True)
class Estimate:
    mutants: float
    seconds: float | None

    def fits(self, budget: float) -> bool:
        return self.seconds is not None and self.seconds <= budget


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


def store_timing(state: Path, language: str, entry: dict) -> None:
    timing = load_timing(state)
    timing[language] = {**entry, "recorded_at": datetime.now(UTC).isoformat(timespec="seconds")}
    state.mkdir(parents=True, exist_ok=True)
    (state / TIMING).write_text(json.dumps(timing, indent=2, sort_keys=True) + "\n")


def estimate(mutants: float, timing: dict) -> Estimate:
    per_mutant = timing.get("seconds_per_mutant")
    return Estimate(mutants, None if per_mutant is None else mutants * per_mutant)


def defer(language: str, found: Estimate, budget: float, command: str) -> None:
    reason = (
        "no timing from a full run yet"
        if found.seconds is None
        else f"estimate {found.seconds:.0f} s for {found.mutants:.0f} mutants"
        f" is over {budget:.0f} s"
    )
    print(f"{language} mutants: {reason}; deferred to nightly. Run it by hand: {command}")


def survivors(arguments: list[str]) -> int:
    script = ROOT / "scripts" / "mutant-survivors.py"
    return run_process([sys.executable, str(script), "--root", str(ROOT), *arguments]).returncode


# cargo-mutants


def sync_copy(copy: Path) -> None:
    """Make `copy` hold the worktree's tracked and untracked files, writing only what changed."""
    names = git("ls-files", "-z", "--cached", "--others", "--exclude-standard").split("\0")
    wanted = {name for name in names if name and (ROOT / name).is_file()}
    if copy.is_dir():
        for path in copy.rglob("*"):
            if path.is_file() and path.relative_to(copy).as_posix() not in wanted:
                path.unlink()
    for name in wanted:
        content = (ROOT / name).read_bytes()
        target = copy / name
        if target.is_file() and target.read_bytes() == content:
            continue
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content)


def rust_diff_file(workspace: str, base: str, work: Path) -> Path:
    work.mkdir(parents=True, exist_ok=True)
    path = work / f"{workspace}.diff"
    path.write_text(git("diff", f"--relative={workspace}", base, "--", workspace))
    return path


def listed_mutants(workspace: str, diff: Path) -> int:
    command = ["cargo", "mutants", "--list", "--json", "--in-diff", str(diff)]
    result = run_process(command, cwd=ROOT / workspace, capture_output=True, text=True, check=True)
    return len(json.loads(result.stdout)) if result.stdout.strip() else 0


def run_cargo_mutants(workspace: str, label: str, output: Path, extra: list[str]) -> int:
    work = ROOT / workspace / "target" / "mutants" / label
    copy = work / "copy"
    sync_copy(copy)
    environment = {**os.environ, "CARGO_TARGET_DIR": str(work / "build")}
    command = ["cargo", "mutants", "--in-place", "--output", str(output), *extra]
    status = run_process(command, cwd=copy / workspace, env=environment).returncode
    if status not in CARGO_FINISHED:
        print(f"mutants: cargo mutants in {workspace} exited {status}", file=sys.stderr)
    return status


def cargo_outcomes(output: Path) -> Path:
    return output / "mutants.out" / "outcomes.json"


def seconds_per_mutant(outcome_files: list[Path]) -> tuple[float, int] | None:
    seconds, mutants = 0.0, 0
    for path in outcome_files:
        if not path.is_file():
            continue
        for outcome in json.loads(path.read_text()).get("outcomes", []):
            if not isinstance(outcome.get("scenario"), dict):
                continue
            mutants += 1
            seconds += sum(phase.get("duration", 0) for phase in outcome.get("phase_results", []))
    return (seconds / mutants, mutants) if mutants else None


def rust_diff(arguments: argparse.Namespace) -> int:
    base = merge_base(arguments.base)
    state = ROOT / STATE
    diffs = {
        workspace: rust_diff_file(workspace, base, state / "diff") for workspace in RUST_WORKSPACES
    }
    counts = {workspace: listed_mutants(workspace, diff) for workspace, diff in diffs.items()}
    found = estimate(sum(counts.values()), load_timing(state).get("rust", {}))
    print(f"rust mutants in the diff since {base[:12]}: {counts}")
    if found.mutants == 0:
        return 0
    if not arguments.no_budget and not found.fits(arguments.budget):
        defer("rust", found, arguments.budget, "make mutants-diff")
        return 0
    started = time.monotonic()
    policy = []
    failed = False
    for workspace, diff in diffs.items():
        if counts[workspace] == 0:
            continue
        output = state / f"diff-{workspace}"
        status = run_cargo_mutants(workspace, "diff", output, ["--in-diff", str(diff)])
        failed |= status not in CARGO_FINISHED
        policy += ["--cargo", f"{workspace}={cargo_outcomes(output)}"]
    print(f"rust mutants: ran in {time.monotonic() - started:.0f} s")
    return 1 if failed else survivors(policy)


def rust_shard(workspace: str, shard: int, shards: int, extra: list[str]) -> tuple[int, Path]:
    output = ROOT / STATE / f"full-{workspace}-{shard}"
    status = run_cargo_mutants(
        workspace, f"shard-{shard}", output, ["--shard", f"{shard - 1}/{shards}", *extra]
    )
    return status, cargo_outcomes(output)


def rust_full(arguments: argparse.Namespace) -> int:
    shards = list(range(1, FULL_SHARDS + 1)) if arguments.shard is None else [arguments.shard]
    jobs = [(workspace, shard) for workspace in arguments.workspace for shard in shards]
    with ThreadPoolExecutor(max_workers=len(shards)) as pool:
        results = list(pool.map(lambda job: rust_shard(*job, FULL_SHARDS, arguments.extra), jobs))
    outcomes = [path for _, path in results]
    if measured := seconds_per_mutant(outcomes):
        store_timing(
            ROOT / STATE, "rust", {"seconds_per_mutant": measured[0], "mutants": measured[1]}
        )
    policy = [
        argument
        for (workspace, _), path in zip(jobs, outcomes, strict=True)
        for argument in ("--cargo", f"{workspace}={path}")
    ]
    failed = any(status not in CARGO_FINISHED for status, _ in results)
    return 1 if failed else survivors(policy)


# Stryker


def mutated_packages() -> list[str]:
    packages = []
    for manifest in sorted((ROOT / PACKAGES).glob("*/package.json")):
        if "mutate" in json.loads(manifest.read_text()).get("scripts", {}):
            packages.append(manifest.parent.name)
    return packages


def line_ranges(diff: str) -> list[tuple[int, int]]:
    """The added line ranges of a `git diff -U0`; a hunk that only deletes adds none."""
    return [
        (int(hunk["start"]), int(hunk["start"]) + int(hunk["count"] or 1) - 1)
        for hunk in HUNK.finditer(diff)
        if hunk["count"] != "0"
    ]


def changed_lines(base: str) -> dict[str, dict[str, list[tuple[int, int]]]]:
    """Added or changed line ranges per TypeScript source file, grouped by package directory."""
    eligible = set(mutated_packages())
    changes: dict[str, dict[str, list[tuple[int, int]]]] = {}
    for name in git("diff", "--name-only", "--diff-filter=AMR", base, "--", str(PACKAGES)).split():
        match = TS_SOURCE.match(name)
        if not match or TS_SKIPPED.search(name) or match["package"] not in eligible:
            continue
        if ranges := line_ranges(git("diff", "-U0", base, "--", name)):
            changes.setdefault(match["package"], {})[match["file"]] = ranges
    return changes


def stryker_report(package: str) -> Path:
    return ROOT / PACKAGES / package / "reports" / "mutation" / "mutation.json"


def install_stryker() -> None:
    command = ["corepack", "pnpm", "install", "--frozen-lockfile"]
    run_process(command, cwd=ROOT / STRYKER_TOOLS, check=True)


def run_turbo_mutate(packages: list[str], stryker_args: list[str]) -> int:
    install_stryker()
    filters = [f"--filter=./packages/{package}" for package in packages]
    command = ["corepack", "pnpm", "exec", "turbo", "run", "mutate", "--concurrency=2", *filters]
    return run_process([*command, "--", *stryker_args], cwd=ROOT / TYPESCRIPT).returncode


def stryker_policy(packages: list[str]) -> list[str]:
    return [
        argument
        for package in packages
        for argument in ("--stryker", f"{PACKAGES / package}={stryker_report(package)}")
    ]


def ts_diff(arguments: argparse.Namespace) -> int:
    base = merge_base(arguments.base)
    changes = changed_lines(base)
    lines = sum(
        end - start + 1
        for files in changes.values()
        for ranges in files.values()
        for start, end in ranges
    )
    timing = load_timing(ROOT / STATE).get("ts", {})
    found = estimate(lines * timing.get("mutants_per_line", 0), timing)
    print(f"ts mutants: {lines} changed source lines in {sorted(changes)} since {base[:12]}")
    if lines == 0:
        return 0
    if not arguments.no_budget and not found.fits(arguments.budget):
        defer("ts", found, arguments.budget, "make ts-mutants-diff")
        return 0
    started = time.monotonic()
    failed = False
    for package, files in changes.items():
        ranges = [f"{name}:{start}-{end}" for name, spans in files.items() for start, end in spans]
        failed |= run_turbo_mutate([package], ["--mutate", ",".join(ranges)]) != 0
    print(f"ts mutants: ran in {time.monotonic() - started:.0f} s")
    return 1 if failed else survivors(stryker_policy(sorted(changes)))


def source_lines(package: str, report: dict) -> int:
    directory = ROOT / PACKAGES / package
    return sum(
        len([line for line in (directory / name).read_text().splitlines() if line.strip()])
        for name in report.get("files", {})
        if (directory / name).is_file()
    )


def ts_full(arguments: argparse.Namespace) -> int:
    packages = arguments.package or mutated_packages()
    started = time.monotonic()
    status = run_turbo_mutate(packages, ["--force"])
    elapsed = time.monotonic() - started
    mutants = lines = 0
    for package in packages:
        if stryker_report(package).is_file():
            report = json.loads(stryker_report(package).read_text())
            mutants += sum(
                len(entry.get("mutants", [])) for entry in report.get("files", {}).values()
            )
            lines += source_lines(package, report)
    if mutants and lines:
        entry = {
            "seconds_per_mutant": elapsed / mutants,
            "mutants_per_line": mutants / lines,
            "mutants": mutants,
        }
        store_timing(ROOT / STATE, "ts", entry)
    return 1 if status != 0 else survivors(stryker_policy(packages))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for name, handler in (("rust-diff", rust_diff), ("ts-diff", ts_diff)):
        diff = commands.add_parser(name, help="mutate the lines changed since BASE")
        diff.add_argument("--base", help="defaults to the merge base with origin/main")
        diff.add_argument("--budget", type=float, default=BUDGET_SECONDS)
        diff.add_argument("--no-budget", action="store_true", help="run whatever the estimate")
        diff.set_defaults(handler=handler)
    full = commands.add_parser("rust-full", help="mutate both Cargo workspaces")
    full.add_argument("--shard", type=int, choices=range(1, FULL_SHARDS + 1))
    full.add_argument("--workspace", action="append", choices=RUST_WORKSPACES)
    full.add_argument("extra", nargs="*", help="arguments for cargo mutants, after --")
    full.set_defaults(handler=rust_full)
    typescript = commands.add_parser("ts-full", help="mutate every package with a mutate script")
    typescript.add_argument("--package", action="append", help="package directory name")
    typescript.set_defaults(handler=ts_full)
    arguments = parser.parse_args(argv)
    if arguments.command == "rust-full" and not arguments.workspace:
        arguments.workspace = list(RUST_WORKSPACES)
    return arguments.handler(arguments)


if __name__ == "__main__":
    sys.stdout.reconfigure(line_buffering=True)
    sys.exit(main())
