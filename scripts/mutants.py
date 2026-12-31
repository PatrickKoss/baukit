#!/usr/bin/env python3
"""Run mutation tests: cargo-mutants for the Cargo workspaces, Stryker for the TypeScript packages.

`rust-diff` and `ts-diff` mutate only the lines changed since BASE. Once a full run has stored its
per-mutant time in .ci-gate/mutants/timing.json, an estimate over the budget runs nothing and prints
"deferred to nightly" with the make target that runs the diff by hand without a budget.

Without the timing of a full run they test changed lines until the budget is used up, store the
timing they measured and print how many are left. Files whose survivors fail the
run go first. .ci-gate/mutants/progress.json records what was tested, so the next run continues with
the rest. The budgets come from `[quality.mutants_budget_seconds]` in scripts/ci-gate.toml:
`first_run` until one mutant was tested, `later` after that. `rust-diff` first builds the unmutated
tests for up to `build` seconds. The next run goes on with a build that took longer. The budget of
`rust-diff` starts once the first cargo-mutants call has run the tests without a mutant. They too
may take up to `build` seconds. In later calls they count against the budget. A run that tests no
mutant counts as `untested` for the gate, and the second one in a row fails. The nightly full run
covers the lines no branch changed.

The checkouts on a host share the copy and the build of `rust-diff`, see
templates/backend/scripts/mutants_build.py. While another checkout uses them, or without room on
the disk, a gate tests nothing and says so. BAUKIT_MUTANTS_TARGET_DIR and
BAUKIT_MUTANTS_USE_WORKSPACE_TARGET choose another build directory for one checkout.

`rust-full` and `ts-full` mutate everything and refresh the timing file. `ts-full --shard K/N` stops
after STRYKER_SHARD_LIMIT_SECONDS. It then fails, names the packages it did not finish and keeps
their results so far, and the next run continues with them. `ts-restore` fetches the results of
earlier nightly runs. The nightly workflow has
too little time for every Rust mutant, so `rust-full --nightly-job J` runs one of NIGHT_SHARDS
shards, picked by the date alone: each shard runs once per cycle. Only a shard that tested all its
mutants stores its timing, per package. `rust-full --shard N` runs one of these shards by hand.

cargo-mutants runs in a copy of the repository, for shards under the workspace's target/mutants. The
tests of several crates read files outside their workspace (fixtures/, models/, templates/). Each
shard has its own copy and build directory, so shards run side by side.

In `rust/` the tests behind `#[ignore]` run too, against one PostgreSQL server that starts with the
first test run and goes when the script ends. Each package gets a cargo-mutants call of its own,
with the features scripts/rust-test-features.py names for it. That list leaves out
`trace-validation`, so a mutant behind it is never compiled. When a mutant survives in a proof or
kernel file that has such code, a second call tests it with the feature on, and that result counts.

What the package's own tests miss then faces the tests of every package in the workspace, in one
last call with the test timeout that cargo-mutants measures on them. That result counts too. Within
a budget these mutants go last, and a diff run names each one it had no time for. In a shard run,
the workspace repeat is skipped when less time is left than the package's own unmutated run took,
and a mutant it did not get to keeps its missed outcome while the shard still counts as covered.

A failing test counts only when it passes without the mutant. After each cargo-mutants call the
tests that failed run again on the unmutated code, against the server the mutants used: at least
five times alone, once next to the other tests of the call, and more often while that is cheap. A
mutant that no other test caught loses its verdict, and the run fails.

Every run ends with scripts/mutant-survivors.py, which fails on survivors in proof or kernel files.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import importlib.util
import json
import math
import os
import re
import secrets
import shutil
import signal
import subprocess
import sys
import time
import tomllib
from collections import Counter
from collections.abc import Callable, Collection, Iterable, Iterator
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field, replace
from datetime import UTC, date, datetime
from functools import cache, partial
from itertools import groupby
from pathlib import Path
from threading import Event
from types import ModuleType

sys.path.append(str(Path(__file__).resolve().parents[1] / "templates/backend/scripts"))
from caught_mutants import (
    INSTA_ENVIRONMENT,
    REPORT_ENVIRONMENT,
    UNMUTATED_LOG,
    Test,
    confirm_caught,
    drop_outcomes,
    drop_unproven,
    have_results,
)
from mutants_build import (
    Build,
    DiskShort,
    compiler_environment,
    compiler_identity,
    drop_stale_entries,
    finished_units,
    link_node_modules,
    shared_build,
)
from mutants_progress import InUse, recorded_process
from process_runner import run_process, running_process, wait_for_end
from shared_postgres import (
    URL_VARIABLE,
    SharedFixture,
    SharedPostgres,
    remove_leftover_containers,
)
from step_count import environment_without_counts, note
from stryker_results import (
    job_summary,
    prepare_saved_results,
    restore,
    saved_results,
    tested_mutants,
)

ROOT = Path(__file__).resolve().parents[1]
SETTINGS = Path("scripts", "ci-gate.toml")
BUDGET_KEY = "mutants_budget_seconds"
PRODUCT = "baukit"
DEFAULT_BUILD_SECONDS = 900
PARTIAL = "partial"
PROGRESS = "progress.json"
# Part of each Rust key in the progress file. Raise it when verdicts of earlier runs must not count.
VERDICT_FORMAT = 2
# One cargo-mutants call tests at most this many mutants; each call first runs the unmutated tests.
BATCH_MUTANTS = 200
STOP_GRACE_SECONDS = 10
STOP_POLL_SECONDS = 0.5
RUNS_WITHOUT_A_MUTANT = 2
INTERRUPTED_EXIT = 130
REGEX_SPECIAL = re.compile(r"[\\.+*?()|\[\]{}^$]")
UNTESTED = {"Unviable", "CompileError", "Ignored", "Pending"}
DATABASE_WORKSPACE = "rust"
POLICY_WORKSPACE = "cli"
RUST_WORKSPACES = (DATABASE_WORKSPACE, POLICY_WORKSPACE)
TYPESCRIPT = "typescript"
PACKAGES = Path(TYPESCRIPT, "packages")
# Its own lockfile: Stryker's Babel 8 would otherwise resolve the Babel 7 peers of React Native.
STRYKER_TOOLS = Path(TYPESCRIPT, "tools", "mutation")
STRYKER_SANDBOXES = Path(TYPESCRIPT, ".stryker-tmp")
STATE = Path(".ci-gate", "mutants")
BUILD_LOG = "build.log"
SHOWN_LOG_LINES = 30
TARGET_DIR_VARIABLE = "BAUKIT_MUTANTS_TARGET_DIR"
WORKSPACE_TARGET_VARIABLE = "BAUKIT_MUTANTS_USE_WORKSPACE_TARGET"
TIMING = "timing.json"
SUMMARY_VARIABLE = "GITHUB_STEP_SUMMARY"
# Ends before the 45 minutes of the nightly job, so the run can still save and say what it left out.
STRYKER_SHARD_LIMIT_SECONDS = 38 * 60
# Seconds without earlier results on hosted runners, measured in the slowest of five nights.
# auth-web and ui-tokens were still running after 2420 and 2560 seconds. A package missing here
# counts by its source lines.
STRYKER_SECONDS = {
    "a11y-core": 847,
    "analytics-core": 158,
    "analytics-posthog-native": 36,
    "analytics-posthog-web": 28,
    "api-runtime": 1990,
    "async": 92,
    "auth-native": 580,
    "auth-node": 452,
    "auth-web": 2600,
    "csp": 124,
    "data-contracts": 1835,
    "data-contracts-expo-sqlite": 214,
    "events": 40,
    "flags-core": 59,
    "integrations-client": 64,
    "localization-core": 98,
    "notifications-core": 194,
    "notifications-expo": 9,
    "preferences-core": 127,
    "purchases-core": 421,
    "purchases-revenuecat": 13,
    "pwa-web": 172,
    "suite-client": 1132,
    "sync-client": 415,
    "telemetry-native": 41,
    "telemetry-web": 106,
    "trace-validation": 31,
    "type-guards": 10,
    "ui-tokens": 2600,
}
STRYKER_SECONDS_PER_LINE = 0.4
FULL_SHARDS = 2
NIGHT_JOBS = 12
NIGHT_SHARDS = 144
NIGHTS = NIGHT_SHARDS // NIGHT_JOBS
CRITICAL_NIGHT_JOBS = 9
CRITICAL_NIGHT_SHARDS = 189
CRITICAL_NIGHTS = CRITICAL_NIGHT_SHARDS // CRITICAL_NIGHT_JOBS
# Ends before the 360 minutes of the nightly job, so the run can still say what it left out.
NIGHT_LIMIT_SECONDS = 330 * 60
CRITICAL_NIGHT_LIMIT_SECONDS = 15 * 60
# On a hosted runner, by package: the seconds until the first mutant and those of one mutant.
CRITICAL_SECONDS = {
    "baukit-auth": (230, 60),
    "baukit-core": (110, 5),
    "baukit-data-subject": (130, 27),
    "baukit-egress": (130, 25),
    "baukit-erasure": (260, 30),
    "baukit-integrations": (110, 20),
    "baukit-push": (130, 20),
    "baukit-ratelimit": (165, 30),
    "baukit-sync": (130, 15),
}
CRITICAL_SECONDS_ELSEWHERE = (165, 36)
# The caught mutants' tests run again without them, once next to every test of the package. That
# takes up to this share of the seconds until the first mutant.
CONFIRMATION_SHARE = 0.7
# cargo-mutants skips #[cfg(test)], not #[cfg(kani)]; proof-mutants.py tests Kani proofs.
KANI_PROOFS_EXCLUDE = ("--exclude-re", r"\bproofs::")
# cargo-mutants: 0 all caught, 2 missed mutants, 3 timeouts. Survivors are the policy's call.
CARGO_FINISHED = {0, 2, 3}
# How far the unmutated runs may pass the deadline. They first build the crate without its mutant.
UNMUTATED_GRACE_SECONDS = 240
TS_SOURCE = re.compile(r"^typescript/packages/(?P<package>[^/]+)/(?P<file>src/.+\.tsx?)$")
TS_SKIPPED = re.compile(r"\.test\.tsx?$|\.d\.ts$|/test-support(?:/|\.tsx?$)")
# Package directory, then source file, to its changed line ranges.
Ranges = dict[str, dict[str, list[tuple[int, int]]]]
HUNK = re.compile(r"^@@ -\S+ \+(?P<start>\d+)(?:,(?P<count>\d+))? @@", re.MULTILINE)


@dataclass(frozen=True)
class Estimate:
    mutants: float
    seconds: float | None

    def fits(self, budget: float) -> bool:
        return self.seconds is not None and self.seconds <= budget


@dataclass(frozen=True)
class Candidate:
    """What one run can test: a Rust mutant, or the changed lines of one TypeScript file.

    The key changes when the file changes.
    """

    name: str
    group: str
    key: str
    blocks: bool
    package: str = ""
    file: str = ""
    missed_by_package: bool = False


@dataclass
class Budget:
    """The time a run may take: `seconds`, which count from `start`.

    A budget with a `limit` starts once the first mutant can be tested. Until then the shared server
    has `limit` seconds to be ready, and after `wait_again` the tests without a mutant have as many.
    """

    seconds: float
    limit: float | None = None
    started: bool = field(init=False)
    since: float = field(init=False)
    late: str = ""

    def __post_init__(self) -> None:
        self.started = self.limit is None
        self.since = time.monotonic()

    @property
    def ends(self) -> float:
        return self.since + (self.seconds if self.started else self.limit)

    @property
    def spent(self) -> float:
        return time.monotonic() - self.since

    def wait_again(self) -> None:
        if not self.started:
            self.since = time.monotonic()

    def start(self) -> None:
        self.started = True
        self.since = time.monotonic()


def end_of(budget: Budget | None) -> float | None:
    return budget.ends if budget else None


@dataclass
class Batch:
    """What a batch left behind. `status` is None when the deadline stopped it.

    `retest` holds the finished keys whose survivors fail the run: the next run tests them again.
    `missed` holds the keys that still need the tests of the whole workspace.
    """

    status: int | None
    finished: set[str] = field(default_factory=set)
    retest: set[str] = field(default_factory=set)
    missed: set[str] = field(default_factory=set)
    seconds: list[float] = field(default_factory=list)
    tested: int = 0
    uncompiled: int = 0
    tested_against_workspace: int = 0
    policy: list[str] = field(default_factory=list)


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


def full_timing(timing: dict) -> dict:
    return {} if timing.get("scope") == PARTIAL else timing


def budget_seconds() -> dict[str, int]:
    return tomllib.loads((ROOT / SETTINGS).read_text())["quality"][BUDGET_KEY]


def build_limit() -> int:
    return budget_seconds().get("build", DEFAULT_BUILD_SECONDS)


def estimate(mutants: float, timing: dict) -> Estimate:
    per_mutant = timing.get("seconds_per_mutant")
    return Estimate(mutants, None if per_mutant is None else mutants * per_mutant)


def estimate_packages(mutants: dict[str, int], timing: dict) -> Estimate:
    """Uses each package's own timing, and the mean of all for one the timed shard did not test."""
    mean = timing.get("seconds_per_mutant")
    if mean is None:
        return Estimate(sum(mutants.values()), None)
    known = timing.get("packages", {})
    seconds = sum(count * known.get(package, mean) for package, count in mutants.items())
    return Estimate(sum(mutants.values()), seconds)


def defer(language: str, found: Estimate, budget: float, command: str) -> None:
    reason = (
        f"estimate {found.seconds:.0f} s for {found.mutants:.0f} mutants is over {budget:.0f} s"
    )
    print(f"{language} mutants: {reason}; deferred to nightly. Run it by hand: {command}")
    note(f"skipped {found.mutants:.0f} mutants that the nightly run tests")
    note(f"untested {reason}; deferred to nightly")


def survivors(arguments: list[str]) -> int:
    script = ROOT / "scripts" / "mutant-survivors.py"
    return run_process([sys.executable, str(script), "--root", str(ROOT), *arguments]).returncode


@cache
def load_script(name: str) -> ModuleType:
    path = Path(__file__).with_name(name)
    spec = importlib.util.spec_from_file_location(path.stem.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def survivor_policy() -> ModuleType:
    return load_script("mutant-survivors.py")


# A run under a budget


def terminate_group(process: subprocess.Popen) -> None:
    """Stop a process that leads its own group. A stop during a build must reach the compilers."""
    with contextlib.suppress(ProcessLookupError):
        os.killpg(process.pid, signal.SIGTERM)
        try:
            wait_for_end(process, time.monotonic() + STOP_GRACE_SECONDS)
        finally:
            os.killpg(process.pid, signal.SIGKILL)


def interrupt(process: subprocess.Popen) -> None:
    """Make cargo-mutants stop its build or test and keep the outcomes it has written."""
    owns_group = os.getpgid(process.pid) == process.pid
    if owns_group:
        os.killpg(process.pid, signal.SIGINT)
    else:
        process.send_signal(signal.SIGINT)
    wait_for_end(process, time.monotonic() + STOP_GRACE_SECONDS)
    with contextlib.suppress(ProcessLookupError):
        if owns_group:
            os.killpg(process.pid, signal.SIGKILL)
        else:
            process.kill()


def wait_until(
    process: subprocess.Popen,
    deadline: float | None,
    stopped: Event | None = None,
    stop: Callable[[subprocess.Popen], None] = interrupt,
    done: Callable[[], bool] = lambda: False,
) -> int | None:
    """The exit status, or None after stopping the process.

    That happens at the deadline, once `stopped` is set, or once the process is `done`.

    Only the main thread sees an interrupt, so a wait in another thread needs `stopped`.
    """
    ends = math.inf if deadline is None else deadline
    while True:
        status = wait_for_end(process, min(ends, time.monotonic() + STOP_POLL_SECONDS))
        if status is not None:
            return status
        if time.monotonic() >= ends or (stopped is not None and stopped.is_set()) or done():
            stop(process)
            return None


def load_progress(state: Path) -> dict:
    path = state / PROGRESS
    return json.loads(path.read_text()) if path.is_file() else {}


def batch_key(item: Candidate) -> tuple[bool, bool, str, str]:
    """One batch takes mutants of one package, or of any package against the whole workspace."""
    package = "" if item.missed_by_package else item.package
    return item.missed_by_package, item.blocks, item.group, package


def report_untested(names: Iterable[str]) -> None:
    """Say which mutants no verdict exists for: their package missed them and time ran out."""
    for name in sorted(names):
        print(f"not tested against the workspace, missed by its own package: {name}")


@dataclass
class BudgetedRun:
    """Tests candidates batch by batch until the budget ends and records each batch as it ends.

    A mutant that its own package misses goes to the end of the queue, for the tests of the whole
    workspace.
    """

    language: str
    pending: list[Candidate]
    run_batch: Callable[[list[Candidate], int, Budget, Callable[[Batch], None]], None]
    command: str
    unit: str
    kept: Build
    build: Callable[[list[Candidate], float], tuple[int | None, int]] | None = None
    tested: int = 0
    tested_against_workspace: int = 0
    settled: int = 0
    uncompiled: int = 0
    failed: bool = False
    seconds: list[float] = field(default_factory=list)
    policy: list[str] = field(default_factory=list)
    done: set[str] = field(default_factory=set)

    def run(self, override: float | None) -> int:
        state = ROOT / STATE
        stored = load_progress(state).get(self.language, {})
        self.done = set(stored.get("tested", [])) & {item.key for item in self.pending}
        self.pending = [item for item in self.pending if item.key not in self.done]
        if not self.pending:
            print(f"{self.language} mutants: earlier runs tested every changed line")
            note("empty earlier runs tested every changed line")
            return 0
        missed = set(stored.get("missed_by_package", []))
        self.pending = [
            replace(item, missed_by_package=item.key in missed) for item in self.pending
        ]
        self.pending.sort(key=lambda item: (item.missed_by_package, not item.blocks))
        timed = self.language in load_timing(state) and self.kept.empty_runs == 0
        seconds = override or budget_seconds()["later" if timed else "first_run"]
        limit, first = None, ""
        if self.build:
            if (status := self.build_in_time()) is not None:
                return status
            limit = build_limit()
            first = f", after the tests without a mutant, which may take up to {limit:.0f} s"
        print(
            f"{self.language} mutants: no timing from a full run yet; testing for up to "
            f"{seconds:.0f} s{first}"
        )
        budget = Budget(seconds, limit)
        self.run_until(budget)
        return self.report(budget)

    def build_in_time(self) -> int | None:
        """Build the tests of the first batch, so the budget is for mutants. The status, or None."""
        started, seconds = time.monotonic(), build_limit()
        print(f"{self.language} mutants: building the tests for up to {seconds:.0f} s")
        status, finished = self.build(self.next_batch(), started + seconds - lost_seconds())
        if status is None and finished:
            self.leave_untested(
                f"the build of the tests did not finish in {seconds:.0f} s; it got {finished} "
                "steps further and the next run goes on from there"
            )
            return 0
        if status is None:
            return self.end_empty_run(
                f"the build of the tests finished no crate in {seconds:.0f} s, so its limit is too "
                "short for this computer",
                "build",
            )
        print(f"{self.language} mutants: built the tests in {time.monotonic() - started:.0f} s")
        return 1 if status else None

    def run_until(self, budget: Budget) -> None:
        number = 0
        while self.pending and not self.failed and time.monotonic() < budget.ends:
            number += 1
            self.run_batch(self.next_batch(), number, budget, self.record)

    def next_batch(self) -> list[Candidate]:
        first = self.pending[0]
        batch = []
        for item in self.pending[:BATCH_MUTANTS]:
            if batch_key(item) != batch_key(first):
                break
            batch.append(item)
        return batch

    def record(self, batch: Batch) -> None:
        settled = batch.finished | batch.missed
        self.failed = batch.status is not None and (
            batch.status not in CARGO_FINISHED or not settled
        )
        if batch.status in CARGO_FINISHED and not settled:
            print(f"{self.language} mutants: a batch ended without a result; the run fails")
        self.settled += len(settled)
        self.tested += batch.tested
        self.tested_against_workspace += batch.tested_against_workspace
        self.seconds += batch.seconds
        self.policy += batch.policy
        self.done |= batch.finished - batch.retest
        again = [
            replace(item, missed_by_package=True)
            for item in self.pending
            if item.key in batch.missed
        ]
        self.pending = [item for item in self.pending if item.key not in settled] + again
        self.uncompiled += batch.uncompiled
        if self.settled > self.uncompiled or batch.tested:
            self.kept.forget_empty_runs()
        if self.seconds:
            mean = sum(self.seconds) / len(self.seconds)
            entry = {"seconds_per_mutant": mean, "mutants": len(self.seconds), "scope": PARTIAL}
            store_timing(ROOT / STATE, self.language, entry)
        self.store_progress()

    def store_progress(self) -> None:
        state = ROOT / STATE
        state.mkdir(parents=True, exist_ok=True)
        entry = {
            "tested": sorted(self.done),
            "missed_by_package": sorted(
                item.key for item in self.pending if item.missed_by_package
            ),
        }
        progress = {**load_progress(state), self.language: entry}
        staged = state / f"{PROGRESS}.{self.language}.tmp"
        staged.write_text(json.dumps(progress, indent=2, sort_keys=True) + "\n")
        staged.replace(state / PROGRESS)

    def report(self, budget: Budget) -> int:
        seconds = budget.spent
        status = survivors(self.policy) if self.policy else 0
        if self.failed:
            return 1
        waiting = [item.name for item in self.pending if item.missed_by_package]
        if not self.tested and self.settled == self.uncompiled and len(self.pending) > len(waiting):
            broken = f"; {self.uncompiled} mutants did not compile" if self.uncompiled else ""
            if budget.late:
                return self.end_empty_run(budget.late, "build")
            return self.end_empty_run(
                f"no mutant got a verdict in {seconds:.0f} s{broken}", "first_run"
            )
        report_untested(waiting)
        if self.settled and not self.pending and self.settled == self.uncompiled:
            self.leave_untested(f"none of the {self.uncompiled} mutants compiles")
            return status
        again = ""
        if self.tested_against_workspace:
            again = f", and {self.tested_against_workspace} against the whole workspace"
        print(
            f"{self.language} mutants: tested {self.tested} in {seconds:.0f} s{again}; "
            f"{len(self.pending)} {self.unit} left in changed lines. "
            f"Test them all by hand: {self.command}"
        )
        if tested := max(self.tested, self.tested_against_workspace):
            note(f"checked {tested} mutants")
            if self.pending:
                unit = "" if self.unit == "mutants" else f" {self.unit}"
                note(f"partial tested {tested}, {len(self.pending)}{unit} left for the next run")
        else:
            note(f"untested {budget.late or 'the budget ended before the next batch finished'}")
        note(f"skipped {len(self.pending)} {self.unit} left for the next run")
        return status

    def leave_untested(self, reason: str) -> None:
        self.store_progress()
        print(f"{self.language} mutants: 0 mutants tested, {reason}")
        note(f"untested {reason}")
        note(f"skipped {len(self.pending)} {self.unit} left for the next run")

    def end_empty_run(self, reason: str, budget: str) -> int:
        """The second run in a row that ends without a result fails."""
        runs = self.kept.count_empty_run()
        self.leave_untested(reason)
        if runs < RUNS_WITHOUT_A_MUTANT:
            return 0
        print(
            f"{self.language} mutants: {runs} runs in a row tested no mutant, now because "
            f"{reason}. Run `{self.command}` once, or raise {budget} in [quality.{BUDGET_KEY}] of "
            f"{SETTINGS}; the build continues where it stopped"
        )
        return 1


# cargo-mutants


def sync_copy(copy: Path) -> None:
    """Make `copy` hold the worktree's tracked and untracked files, writing only what changed.

    Tests of the repository itself read links and modes too, so the copy keeps both.
    """
    names = git("ls-files", "-z", "--cached", "--others", "--exclude-standard").split("\0")
    wanted = {name for name in names if name and is_file_or_link(ROOT / name)}
    drop_stale_entries(ROOT, copy, wanted)
    for name in wanted:
        source, target = ROOT / name, copy / name
        target.parent.mkdir(parents=True, exist_ok=True)
        try:
            if same_file(source, target):
                continue
            target.unlink(missing_ok=True)
            shutil.copy(source, target, follow_symlinks=False)
        except FileNotFoundError:
            target.unlink(missing_ok=True)
    link_node_modules(ROOT, copy, wanted)


def is_file_or_link(path: Path) -> bool:
    return path.is_symlink() or path.is_file()


def same_file(source: Path, target: Path) -> bool:
    if source.is_symlink() or target.is_symlink():
        both = source.is_symlink() and target.is_symlink()
        return both and source.readlink() == target.readlink()
    if not target.is_file() or source.stat().st_mode != target.stat().st_mode:
        return False
    return source.read_bytes() == target.read_bytes()


def rust_diff_file(workspace: str, base: str, work: Path) -> Path:
    work.mkdir(parents=True, exist_ok=True)
    path = work / f"{workspace}.diff"
    path.write_text(git("diff", f"--relative={workspace}", base, "--", workspace))
    return path


def listed_mutants(workspace: str, *filters: str) -> list[dict]:
    command = ["cargo", "mutants", "--list", "--json", *KANI_PROOFS_EXCLUDE, *filters]
    result = run_process(command, cwd=ROOT / workspace, capture_output=True, text=True, check=True)
    return json.loads(result.stdout) if result.stdout.strip() else []


def mutated_crates(mutants: list[dict]) -> list[str]:
    return sorted({mutant["package"] for mutant in mutants})


def cargo_metadata(workspace: str) -> dict:
    command = ["cargo", "metadata", "--format-version", "1", "--no-deps"]
    found = run_process(command, cwd=ROOT / workspace, capture_output=True, text=True, check=True)
    return json.loads(found.stdout)


def test_features(workspace: str, package: str, left_out: tuple[str, ...] = ()) -> list[str]:
    """The cargo-mutants arguments that turn on the features rust-tests.sh tests `package` with.

    `left_out` adds features that rust-tests.sh leaves out.
    """
    features = load_script("rust-test-features.py").test_features(
        cargo_metadata(workspace), ["--package", package]
    )
    features += [f"{package}/{feature}" for feature in left_out]
    return ["--features", ",".join(features)] if features else []


def has_other_packages(workspace: str) -> bool:
    return len(cargo_metadata(workspace)["packages"]) > 1


def workspace_test_arguments(workspace: str) -> list[str]:
    """The arguments that give a mutant the tests of every package, with their features.

    They go to the test command alone. cargo-mutants builds with only the mutated package selected,
    where cargo rejects the features of another one. Its own `--test-workspace` would leave the
    unmutated run, which sets the timeout, with the tests of the mutated packages.
    """
    features = load_script("rust-test-features.py").test_features(cargo_metadata(workspace), [])
    return ["--", "--workspace", *(["--features", ",".join(features)] if features else [])]


@dataclass(frozen=True)
class CargoRun:
    """One cargo-mutants call.

    It has one package, because cargo tests a mutant with only that. Without a package it gives the
    mutants that `filters` select the tests of the whole workspace.
    """

    workspace: str
    package: str | None
    label: str
    output: Path
    filters: list[str]
    left_out: tuple[str, ...] = ()
    stopped: Event = field(default_factory=Event, compare=False)
    shared: Build | None = None

    @property
    def copy(self) -> Path:
        if self.shared:
            return self.shared.tree
        return ROOT / self.workspace / "target" / "mutants" / self.label / "copy"


def server_holder(kind: str) -> list[str]:
    name = f"baukit-mutants-{kind}-{os.getpid()}-{secrets.token_hex(4)}"
    return ["sh", "scripts/shared-server.sh", kind, name]


@cache
def packages_that_start_keycloak() -> set[str]:
    listing = ". scripts/nextest-keycloak.sh && packages_that_start_keycloak"
    return set(
        run_process(
            ["sh", "-c", listing], cwd=ROOT, capture_output=True, text=True, check=True
        ).stdout.split()
    )


@dataclass(frozen=True)
class SharedServers:
    """The servers the tests of every package share. Each starts when a package first needs it.

    Tests that each start their own Keycloak do so at the same time and take minutes.
    """

    postgres: SharedPostgres
    keycloak: SharedFixture

    def environment(self, package: str | None, deadline: float | None) -> dict[str, str] | None:
        """The variables of the package's tests, or None when a server is not ready in time."""
        address = self.postgres.url(deadline)
        if address is None:
            return None
        if package is not None and package not in packages_that_start_keycloak():
            return {URL_VARIABLE: address}
        keycloak = self.keycloak.environment(deadline)
        return None if keycloak is None else {URL_VARIABLE: address, **keycloak}


@contextlib.contextmanager
def shared_servers() -> Iterator[SharedServers]:
    with (
        SharedPostgres(server_holder("postgres"), ROOT) as postgres,
        SharedFixture(server_holder("keycloak"), ROOT, "Keycloak") as keycloak,
    ):
        yield SharedServers(postgres, keycloak)


def pull_test_images(package: str | None, deadline: float | None) -> None:
    """Pull what the tests of the package start, all images without one.

    After a failed pull the tests ask the registry themselves, so only they decide the run.
    """
    pull = ["scripts/pull-test-images.sh", *([package] if package else [])]
    timeout = None if deadline is None else max(0.0, deadline - time.monotonic())
    with contextlib.suppress(subprocess.TimeoutExpired):
        run_process(["sh", *pull], cwd=ROOT, timeout=timeout)


def policy_tools() -> dict[str, str]:
    """Install the deploy tools the CLI tests run (the copy has no .tools)."""
    install = ["scripts/install-deploy-tools.sh", "--only", "helm,kustomize,kyverno,sops,flux"]
    run_process(["bash", *install], cwd=ROOT, check=True)
    return {"BAUKIT_TOOLS_DIR": os.environ.get("BAUKIT_TOOLS_DIR", str(ROOT / ".tools"))}


def builds_in_the_checkout(run: CargoRun) -> bool:
    return os.environ.get(WORKSPACE_TARGET_VARIABLE) == "1" and run.label in ("diff", "shard-1")


def compiler_choice() -> dict[str, str]:
    return compiler_environment(tomllib.loads((ROOT / SETTINGS).read_text()))


@contextlib.contextmanager
def diff_build() -> Iterator[Build | None]:
    """The build all checkouts on this host share, or None when a gate host or CI chose another."""
    chosen = os.environ.get(TARGET_DIR_VARIABLE, "").strip()
    if chosen or os.environ.get(WORKSPACE_TARGET_VARIABLE) == "1":
        yield None
        return
    rustc = run_process(
        ["rustc", "-vV"], cwd=ROOT / DATABASE_WORKSPACE, capture_output=True, text=True, check=True
    ).stdout
    with shared_build(PRODUCT, compiler_identity(rustc, compiler_choice())) as build:
        yield build


def recorded(run: CargoRun, process: subprocess.Popen, output: Path | None = None):
    """Let the next run stop the process when this one is killed."""
    if run.shared is None:
        return contextlib.nullcontext()
    return recorded_process(run.shared.folder, process, output)


def cargo_target_dir(run: CargoRun) -> Path:
    if run.shared:
        return run.shared.target / run.workspace
    if builds_in_the_checkout(run):
        return ROOT / run.workspace / "target"
    override = os.environ.get(TARGET_DIR_VARIABLE, "").strip()
    if override and run.label in ("diff", "shard-1"):
        return Path(override).expanduser().resolve() / run.workspace
    return run.copy.with_name("build")


def cargo_environment(run: CargoRun) -> dict[str, str]:
    """The same for every build in the target directory, or Cargo would build it again."""
    return {
        **environment_without_counts(),
        **REPORT_ENVIRONMENT,
        **compiler_choice(),
        "CARGO_TARGET_DIR": str(cargo_target_dir(run)),
    }


def build_tests(
    shared: Build | None, batch: list[Candidate], ends: float
) -> tuple[int | None, int]:
    """Build the unmutated tests that `batch` needs. No status when the time ended first.

    The second number is how many parts of crates Cargo finished.
    """
    workspace, package = batch[0].group, batch[0].package
    if batch[0].missed_by_package:
        selection = workspace_test_arguments(workspace)[1:]
    else:
        selection = ["--package", package, *test_features(workspace, package)]
    log = ROOT / STATE / BUILD_LOG
    log.parent.mkdir(parents=True, exist_ok=True)
    run = CargoRun(workspace, package, "diff", log.parent, [], shared=shared)
    environment = {"CARGO_BUILD_JOBS": str(build_jobs()), **cargo_environment(run)}
    command = ["cargo", "nextest", "run", "--no-run", *selection]
    since = time.time() - lost_seconds()
    status, output = RunsWithoutMutant(run, environment, log, ends).run(command)
    if status:
        print("\n".join(output.splitlines()[-SHOWN_LOG_LINES:]), file=sys.stderr)
        print(
            f"mutants: the unmutated tests of {package} do not build, exit {status}, so no mutant "
            f"was tested; the run fails. Log: {log}"
        )
    return status, finished_units(cargo_target_dir(run), since)


def baseline_ended(outcomes: Path) -> bool:
    """Whether cargo-mutants has recorded its run without a mutant. It may be writing the file."""
    try:
        found = json.loads(outcomes.read_text())["outcomes"]
    except (FileNotFoundError, json.JSONDecodeError):
        return False
    return any(outcome.get("scenario") == "Baseline" for outcome in found)


def wait_for_mutants(
    process: subprocess.Popen, budget: Budget | None, outcomes: Path, stopped: Event
) -> int | None:
    """The exit status, or None at the end of the budget, which starts after the first baseline."""
    if budget is None or budget.started:
        return wait_until(process, end_of(budget), stopped)
    budget.wait_again()
    status = wait_until(
        process, budget.ends, stopped, lambda _: None, partial(baseline_ended, outcomes)
    )
    if baseline_ended(outcomes):
        spent = budget.spent
        budget.start()
        print(f"rust mutants: the tests without a mutant took {spent:.0f} s", flush=True)
    elif status is None:
        budget.late = f"the tests without a mutant took longer than {budget.limit:.0f} s"
        interrupt(process)
    if status is not None or not budget.started:
        return status
    return wait_until(process, budget.ends, stopped)


def run_cargo_mutants(
    servers: SharedServers, run: CargoRun, budget: Budget | None = None
) -> int | None:
    workspace, copy = run.workspace, run.copy
    sync_copy(copy)
    shutil.rmtree(run.output, ignore_errors=True)
    run.output.parent.mkdir(parents=True, exist_ok=True)
    environment = cargo_environment(run)
    if workspace == DATABASE_WORKSPACE:
        variables = servers.environment(run.package, end_of(budget))
        if variables is None:
            if not budget.started:
                budget.late = f"the shared test servers were not ready in {budget.limit:.0f} s"
            print("mutants: the shared test servers were not ready in time", file=sys.stderr)
            return None
        environment.update(variables)
        pull_test_images(run.package, end_of(budget))
    if workspace == POLICY_WORKSPACE:
        environment.update(policy_tools())
    if run.package is None:
        selection = [*run.filters, *workspace_test_arguments(workspace)]
    else:
        features = test_features(workspace, run.package, run.left_out)
        selection = ["--package", run.package, *features, *run.filters]
    tasks = ["--jobserver-tasks", str(jobserver_tasks())]
    command = [
        "cargo",
        "mutants",
        "--in-place",
        *tasks,
        *KANI_PROOFS_EXCLUDE,
        "--output",
        str(run.output),
        *selection,
    ]
    outcomes = cargo_outcomes(run.output)
    try:
        with (
            running_process(command, interrupt, cwd=copy / workspace, env=environment) as process,
            recorded(run, process, run.output),
        ):
            status = wait_for_mutants(process, budget, outcomes, run.stopped)
        if status is not None and status not in CARGO_FINISHED:
            tests = run.package or "the workspace"
            print(f"mutants: cargo mutants for {tests} exited {status}", file=sys.stderr)
        ends = budget.ends if budget else math.inf
        grace = max(ends, time.monotonic() + UNMUTATED_GRACE_SECONDS)
        without_mutants = confirm_caught(
            outcomes,
            RunsWithoutMutant(run, environment, run.output / UNMUTATED_LOG, grace).run,
            lambda: ends - time.monotonic(),
        )
    except BaseException:
        drop_unproven(outcomes)
        raise
    finally:
        if workspace == DATABASE_WORKSPACE:
            remove_leftover_containers(copy)
    return status if without_mutants == 0 else without_mutants


@dataclass(frozen=True)
class RunsWithoutMutant:
    """Runs test commands on the unmutated copy against the server and build of the mutants."""

    run_of: CargoRun
    environment: dict[str, str]
    log: Path
    ends: float

    def run(self, command: list[str], until: Collection[Test] = ()) -> tuple[int | None, str]:
        """Run `command`, and stop it once each test in `until` has a result."""
        if self.run_of.stopped.is_set():
            return None, ""
        sync_copy(self.run_of.copy)
        with (
            self.log.open("w") as output,
            running_process(
                command,
                terminate_group,
                cwd=self.run_of.copy / self.run_of.workspace,
                env={**self.environment, **INSTA_ENVIRONMENT},
                stdout=output,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            ) as process,
            recorded(self.run_of, process),
        ):
            done = partial(have_results, self.log, set(until))
            status = wait_until(process, self.ends, self.run_of.stopped, terminate_group, done)
        return status, self.log.read_text(errors="replace")


def jobserver_tasks() -> int:
    """Under a jobserver Cargo ignores its own limit and runs one job more than it has, see
    https://github.com/rust-lang/cargo/blob/0.101.0/src/compiler/build_runner/mod.rs#L101-L117"""
    return build_jobs() - 1


def lost_seconds() -> int:
    """What an earlier try took, which ended because its build needed too much memory."""
    return int(os.environ.get("BAUKIT_GATE_LOST_SECONDS") or 0)


def build_jobs() -> int:
    """Cargo's job limit, which follows the memory of a remote step, or the step's grant of the
    gate's workers, or every online core outside the gate."""
    limit = os.environ.get("CARGO_BUILD_JOBS", "")
    if limit.isdecimal() and int(limit):
        return int(limit)
    return int(os.environ.get("BAUKIT_GATE_WORKERS") or os.cpu_count() or 1)


def cargo_outcomes(output: Path) -> Path:
    return output / "mutants.out" / "outcomes.json"


def left_out_features(text: str) -> tuple[str, ...]:
    """The features this source names that rust-tests.sh leaves out."""
    excluded = load_script("rust-test-features.py").EXCLUDED
    return tuple(sorted(name for name in excluded if f'feature = "{name}"' in text))


def missed_mutants(run: CargoRun) -> dict[str, str]:
    """The name of each mutant `run` missed, with its file."""
    path = cargo_outcomes(run.output)
    if not path.is_file():
        return {}
    return {
        outcome["scenario"]["Mutant"]["name"]: outcome["scenario"]["Mutant"]["file"]
        for outcome in json.loads(path.read_text()).get("outcomes", [])
        if outcome.get("summary") == "MissedMutant"
    }


def selected_by_name(mutants: dict[str, str]) -> list[str]:
    """The cargo-mutants filters for these names, with their files.

    cargo-mutants 27.1.0 applies no name filter to its "delete field" mutants.
    """
    return [
        *(part for file in sorted(set(mutants.values())) for part in ("--file", file)),
        *(part for name in mutants for part in ("--re", name_pattern(name))),
    ]


def survivors_behind_left_out_features(run: CargoRun) -> dict[str, tuple[str, tuple[str, ...]]]:
    """Survivors that fail the run, in files with code this run may not have compiled.

    Maps the mutant name to its file and the features to turn on.
    """
    missed = missed_mutants(run)
    if not missed:
        return {}
    guarded = survivor_policy().guarded_files(ROOT, [run.workspace])
    found = {}
    for name, file in missed.items():
        source = f"{run.workspace}/{file}"
        features = left_out_features((ROOT / source).read_text())
        if features and fails_the_run(source, guarded):
            found[name] = (file, features)
    return found


def replace_outcomes(
    path: Path, names: set[str], second: Path, *, keep_untested: bool = False
) -> None:
    """Give each of `names` its outcome in `second`, or none unless `keep_untested` is set."""
    report = json.loads(path.read_text())
    again = json.loads(second.read_text()).get("outcomes", []) if second.is_file() else []
    by_name = {
        outcome["scenario"]["Mutant"]["name"]: outcome
        for outcome in again
        if isinstance(outcome.get("scenario"), dict)
    }
    outcomes = []
    for outcome in report["outcomes"]:
        scenario = outcome.get("scenario")
        name = scenario["Mutant"]["name"] if isinstance(scenario, dict) else None
        if name not in names:
            outcomes.append(outcome)
        elif name in by_name:
            phases = outcome.get("phase_results", []) + by_name[name].get("phase_results", [])
            outcomes.append({**by_name[name], "phase_results": phases})
        elif keep_untested:
            outcomes.append(outcome)
    path.write_text(json.dumps({**report, "outcomes": outcomes}, indent=2) + "\n")


def run_with_every_feature(
    servers: SharedServers, run: CargoRun, budget: Budget | None = None
) -> int | None:
    """Run cargo-mutants, then test survivors in code behind left-out features with these on."""
    status = run_cargo_mutants(servers, run, budget)
    hidden = survivors_behind_left_out_features(run)
    if not hidden:
        return status
    second = replace(
        run,
        output=run.output.with_name(f"{run.output.name}-left-out-features"),
        filters=selected_by_name({name: file for name, (file, _) in hidden.items()}),
        left_out=tuple(sorted({name for _, features in hidden.values() for name in features})),
    )
    shutil.rmtree(second.output, ignore_errors=True)
    if status in CARGO_FINISHED:
        features = ", ".join(second.left_out)
        print(
            f"mutants: the {len(hidden)} missed above may be code that was not compiled; "
            f"testing again with {features}, and that result counts"
        )
        again = run_cargo_mutants(servers, second, budget)
        status = status if again in CARGO_FINISHED else again
    replace_outcomes(cargo_outcomes(run.output), set(hidden), cargo_outcomes(second.output))
    return status


def workspace_run(workspace: str, label: str, output: Path, mutants: dict[str, str]) -> CargoRun:
    return CargoRun(workspace, None, label, output, selected_by_name(mutants))


def unmutated_seconds(runs: Iterable[CargoRun]) -> float:
    """The longest unmutated run (build and tests) among `runs`, from their outcomes."""
    longest = 0.0
    for run in runs:
        path = cargo_outcomes(run.output)
        if not path.is_file():
            continue
        for outcome in json.loads(path.read_text()).get("outcomes", []):
            if outcome.get("scenario") == "Baseline":
                phases = outcome.get("phase_results", [])
                longest = max(longest, sum(phase.get("duration", 0) for phase in phases))
    return longest


def test_missed_against_workspace(
    servers: SharedServers,
    runs: list[CargoRun],
    budget: Budget | None = None,
    *,
    blocking_only: bool = False,
    keep_missed: bool = False,
) -> int | None:
    """Give what the packages of one Cargo workspace missed the tests of all of them.

    That result counts. A mutant the run did not get to loses its outcome and is reported, unless
    `keep_missed` is set, in which case it keeps its missed outcome and the repeat is skipped when
    less time is left than the own package's unmutated run took.
    """
    workspace, label = runs[0].workspace, runs[0].label
    guarded = survivor_policy().guarded_files(ROOT, [workspace]) if blocking_only else set()
    missed = []
    for run in runs:
        found = missed_mutants(run)
        if blocking_only:
            found = {
                name: file
                for name, file in found.items()
                if fails_the_run(f"{workspace}/{file}", guarded)
            }
        missed.append((run, found))
    names = {name: file for _, found in missed for name, file in found.items()}
    if not names or not has_other_packages(workspace):
        return 0
    if keep_missed and budget is not None:
        remaining = budget.ends - time.monotonic()
        needed = unmutated_seconds(runs)
        if remaining <= 0 or remaining < needed:
            print(
                f"mutants: skipping the workspace retest of {len(names)} missed: "
                f"{max(remaining, 0):.0f} s left, own package's unmutated run took {needed:.0f} s"
            )
            return 0
    print(f"mutants: testing the {len(names)} missed above with the tests of all of {workspace}/")
    output = ROOT / STATE / f"workspace-{workspace}-{label}"
    second = replace(
        workspace_run(workspace, label, output, names),
        stopped=runs[0].stopped,
        shared=runs[0].shared,
    )
    shutil.rmtree(output, ignore_errors=True)
    in_time = budget is None or time.monotonic() < budget.ends
    status = run_cargo_mutants(servers, second, budget) if in_time else None
    for run, found in missed:
        if not found:
            continue
        replace_outcomes(
            cargo_outcomes(run.output),
            set(found),
            cargo_outcomes(output),
            keep_untested=keep_missed,
        )
    if not keep_missed:
        report_untested(names.keys() - mutants_in(output))
        return status
    return 0 if status is None else status


def mutants_in(output: Path) -> set[str]:
    path = cargo_outcomes(output)
    if not path.is_file():
        return set()
    return {
        outcome["scenario"]["Mutant"]["name"]
        for outcome in json.loads(path.read_text()).get("outcomes", [])
        if isinstance(outcome.get("scenario"), dict)
    }


def note_tested(runs: list[CargoRun]) -> None:
    note(f"checked {sum(len(mutants_in(run.output)) for run in runs)} mutants")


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


def rust_candidates(listed: dict[str, list[dict]], guarded: set[str]) -> list[Candidate]:
    found = []
    for workspace, mutants in listed.items():
        for mutant in mutants:
            path = f"{workspace}/{mutant['file']}"
            digest = hashlib.sha256((ROOT / path).read_bytes()).hexdigest()
            name = mutant["name"]
            blocks = fails_the_run(path, guarded)
            found.append(
                Candidate(
                    name,
                    workspace,
                    f"{VERDICT_FORMAT} {digest} {name}",
                    blocks,
                    mutant["package"],
                    mutant["file"],
                )
            )
    return found


def fails_the_run(path: str, guarded: set[str]) -> bool:
    policy = survivor_policy()
    return policy.blocks(policy.Survivor(path, 0, ""), guarded)


def name_pattern(name: str) -> str:
    return f"^{REGEX_SPECIAL.sub(lambda match: chr(92) + match[0], name)}$"


@dataclass(frozen=True)
class DiffRuns:
    """What every call of cargo-mutants for the diff uses."""

    servers: SharedServers
    shared: Build | None


def rust_batch(
    uses: DiffRuns,
    candidates: list[Candidate],
    number: int,
    budget: Budget,
    record: Callable[[Batch], None],
) -> None:
    workspace, package = candidates[0].group, candidates[0].package
    output = ROOT / STATE / f"budget-{workspace}-{number}"
    selected = {item.name: item.file for item in candidates}
    second = candidates[0].missed_by_package
    if second:
        run = workspace_run(workspace, "diff", output, selected)
        test = run_cargo_mutants
    else:
        diff = ["--in-diff", str(ROOT / STATE / "diff" / f"{workspace}.diff")]
        run = CargoRun(workspace, package, "diff", output, [*diff, *selected_by_name(selected)])
        test = run_with_every_feature
    run = replace(run, shared=uses.shared)
    status = None
    try:
        status = test(uses.servers, run, budget)
    finally:
        missed: set[str] = set()
        if not second and has_other_packages(workspace):
            missed = missed_mutants(run).keys() & selected.keys()
        batch = rust_results(candidates, workspace, output, status, missed)
        if missed:
            drop_outcomes(cargo_outcomes(output), missed)
        record(batch)


def rust_results(
    candidates: list[Candidate],
    workspace: str,
    output: Path,
    status: int | None,
    missed: set[str],
) -> Batch:
    """What the batch tested. `missed` names the mutants that still face the whole workspace."""
    path = cargo_outcomes(output)
    if not path.is_file():
        return Batch(status)
    batch = Batch(status, policy=["--cargo", f"{workspace}={path}"])
    by_name = {item.name: item for item in candidates}
    for outcome in json.loads(path.read_text()).get("outcomes", []):
        summary = outcome.get("summary")
        if not isinstance(outcome.get("scenario"), dict):
            continue
        candidate = by_name.get(outcome["scenario"]["Mutant"]["name"])
        if candidate is None:
            continue
        batch.seconds.append(
            sum(phase.get("duration", 0) for phase in outcome.get("phase_results", []))
        )
        if candidate.missed_by_package:
            batch.tested_against_workspace += 1
        else:
            batch.tested += summary not in UNTESTED
            batch.uncompiled += summary == "Unviable"
        if candidate.name in missed:
            batch.missed.add(candidate.key)
            continue
        batch.finished.add(candidate.key)
        if candidate.blocks and summary == "MissedMutant":
            batch.retest.add(candidate.key)
    return batch


def rust_diff(arguments: argparse.Namespace) -> int:
    base = merge_base(arguments.base)
    state = ROOT / STATE
    diffs = {
        workspace: rust_diff_file(workspace, base, state / "diff") for workspace in RUST_WORKSPACES
    }
    listed = {
        workspace: listed_mutants(workspace, "--in-diff", str(diff))
        for workspace, diff in diffs.items()
    }
    counts = {workspace: len(mutants) for workspace, mutants in listed.items()}
    packages = Counter(mutant["package"] for mutants in listed.values() for mutant in mutants)
    found = estimate_packages(packages, full_timing(load_timing(state).get("rust", {})))
    print(f"rust mutants in the diff since {base[:12]}: {counts}")
    if found.mutants == 0:
        note("empty the branch changes no line that has mutants")
        return 0
    budget = arguments.budget or budget_seconds()["later"]
    budgeted = not arguments.no_budget and not found.fits(budget)
    if budgeted and found.seconds is not None and not arguments.no_defer:
        defer("rust", found, budget, "make mutants-diff")
        return 0
    try:
        with diff_build() as shared, shared_servers() as servers:
            if budgeted:
                return budgeted_rust_diff(servers, shared, listed, arguments.budget)
            return complete_rust_diff(servers, shared, diffs, listed)
    except (InUse, DiskShort) as short:
        if arguments.no_budget:
            raise SystemExit(f"mutants: {short}") from None
        busy = "another checkout runs mutants on this host"
        reason = busy if isinstance(short, InUse) else str(short)
        print(f"rust mutants: 0 mutants tested, {reason}")
        note(f"untested {reason}")
        note(f"skipped {found.mutants:.0f} mutants")
        return 0


def budgeted_rust_diff(
    servers: SharedServers,
    shared: Build | None,
    listed: dict[str, list[dict]],
    override: float | None,
) -> int:
    guarded = survivor_policy().guarded_files(ROOT, list(RUST_WORKSPACES))
    state = ROOT / STATE / "rust"
    run = BudgetedRun(
        "rust",
        rust_candidates(listed, guarded),
        partial(rust_batch, DiffRuns(servers, shared)),
        "make mutants-diff",
        "mutants",
        shared or Build(state, state),
        partial(build_tests, shared),
    )
    return run.run(override)


def complete_rust_diff(
    servers: SharedServers,
    shared: Build | None,
    diffs: dict[str, Path],
    listed: dict[str, list[dict]],
) -> int:
    started = time.monotonic()
    runs = [
        CargoRun(
            workspace,
            package,
            "diff",
            ROOT / STATE / f"diff-{workspace}" / package,
            ["--in-diff", str(diff)],
            shared=shared,
        )
        for workspace, diff in diffs.items()
        for package in mutated_crates(listed[workspace])
    ]
    statuses = [run_with_every_feature(servers, run) for run in runs]
    statuses += [test_missed_against_workspace(servers, part) for part in by_workspace(runs)]
    if shared:
        shared.forget_empty_runs()
    print(f"rust mutants: ran in {time.monotonic() - started:.0f} s")
    note_tested(runs)
    return rust_verdict(runs, statuses)


def by_workspace(runs: list[CargoRun]) -> list[list[CargoRun]]:
    return [list(part) for _, part in groupby(runs, key=lambda run: run.workspace)]


def rust_verdict(runs: list[CargoRun], statuses: list[int | None]) -> int:
    policy = [
        argument
        for run in runs
        for argument in ("--cargo", f"{run.workspace}={cargo_outcomes(run.output)}")
    ]
    blocked = survivors(policy)
    return 1 if any(status not in CARGO_FINISHED for status in statuses) else blocked


def night_shard(day: date, job: int, jobs: int = NIGHT_JOBS, nights: int = NIGHTS) -> int:
    """The shard a nightly job runs on `day`. `nights` days in a row cover every shard once."""
    return day.toordinal() % nights * jobs + job


@dataclass(frozen=True)
class Shard:
    number: int
    total: int

    @property
    def name(self) -> str:
        return f"shard {self.number} of {self.total}"

    @property
    def argument(self) -> str:
        return f"{self.number - 1}/{self.total}"


@dataclass
class ShardRun:
    """One shard of every package. It is covered when cargo-mutants finished in each of them."""

    shard: Shard
    runs: list[CargoRun]
    statuses: list[int | None] = field(default_factory=list)
    finished: bool = False

    @property
    def covered(self) -> bool:
        return self.finished and CARGO_FINISHED.issuperset(self.statuses)

    def test(self, servers: SharedServers, budget: Budget | None, stopped: Event) -> None:
        workspaces = by_workspace(self.runs)
        for workspace_runs in workspaces:
            completed: list[CargoRun] = []
            try:
                for run in workspace_runs:
                    if stopped.is_set():
                        return
                    status = run_with_every_feature(servers, run, budget)
                    self.statuses.append(status)
                    completed.append(run)
                    if status is None:
                        break
                if stopped.is_set():
                    return
                if completed:
                    self.statuses.append(
                        test_missed_against_workspace(
                            servers, completed, budget, blocking_only=True, keep_missed=True
                        )
                    )
                if stopped.is_set():
                    return
            finally:
                builds = {run.copy.parent for run in workspace_runs}
                if workspace_runs is not workspaces[-1]:
                    builds |= {
                        cargo_target_dir(run)
                        for run in workspace_runs
                        if builds_in_the_checkout(run)
                    }
                for directory in builds:
                    shutil.rmtree(directory, ignore_errors=True)
            if None in self.statuses:
                break
        self.finished = True

    def delete_builds(self) -> None:
        """A build takes over ten gigabytes, and the next night has another shard."""
        for directory in {run.copy.parent for run in self.runs}:
            shutil.rmtree(directory, ignore_errors=True)

    def report(self) -> None:
        if self.covered:
            print(f"rust mutants: {self.shard.name} is covered")
            return
        reason = "failed" if self.finished and None not in self.statuses else "was cut off"
        again = ""
        if self.shard.total in (NIGHT_SHARDS, CRITICAL_NIGHT_SHARDS):
            prefix = (
                "BAUKIT_MUTANTS_BLOCKING_ONLY=1 "
                if self.shard.total == CRITICAL_NIGHT_SHARDS
                else ""
            )
            again = (
                f". Run it by hand: {prefix}BAUKIT_MUTANTS_SHARD={self.shard.number} make mutants"
            )
        print(f"rust mutants: {self.shard.name} {reason} and does not count as covered{again}")


def selected_shards(arguments: argparse.Namespace) -> list[Shard]:
    jobs = CRITICAL_NIGHT_JOBS if arguments.blocking_only else NIGHT_JOBS
    total = CRITICAL_NIGHT_SHARDS if arguments.blocking_only else NIGHT_SHARDS
    nights = total // jobs
    if arguments.nightly_job is not None:
        if not 1 <= arguments.nightly_job <= jobs:
            raise SystemExit(
                f"mutants: --nightly-job must be in 1..{jobs}, got {arguments.nightly_job}"
            )
        number = night_shard(
            arguments.date or datetime.now(UTC).date(), arguments.nightly_job, jobs, nights
        )
        night = (number - 1) // jobs + 1
        print(
            f"rust mutants: shard {number} of {total}, night {night} of {nights}. "
            f"A full cycle takes {nights} nights with {jobs} shards each"
        )
        return [Shard(number, total)]
    if arguments.shard is not None:
        if not 1 <= arguments.shard <= total:
            raise SystemExit(f"mutants: --shard must be in 1..{total}, got {arguments.shard}")
        return [Shard(arguments.shard, total)]
    return [Shard(number, FULL_SHARDS) for number in range(1, FULL_SHARDS + 1)]


def package_timing(shards: list[ShardRun]) -> dict:
    """The seconds per mutant of the covered shards, for each package and for all together."""
    outcomes: dict[str, list[Path]] = {}
    for shard in shards:
        for run in shard.runs if shard.covered else []:
            outcomes.setdefault(run.package, []).append(cargo_outcomes(run.output))
    measured = seconds_per_mutant([path for paths in outcomes.values() for path in paths])
    if measured is None:
        return {}
    packages = {package: seconds_per_mutant(paths) for package, paths in outcomes.items()}
    return {
        "seconds_per_mutant": measured[0],
        "mutants": measured[1],
        "packages": {package: found[0] for package, found in packages.items() if found},
    }


def critical_seconds(package: str, mutants: int) -> int:
    """How long a critical shard with this many mutants of the package takes on a hosted runner."""
    start, each = CRITICAL_SECONDS.get(package, CRITICAL_SECONDS_ELSEWHERE)
    return round(start * (1 + CONFIRMATION_SHARE)) + mutants * each


def largest_shard(count: int, shards: int) -> int:
    return -(-count // shards)


def shards_by_time(counts: list[tuple[str, int]], total_shards: int) -> list[int]:
    """Splits the package with the slowest shard again until every shard is used.

    cargo-mutants fills each shard of a package up to the size of the largest, so one more shard can
    leave the last one empty. A split therefore adds as many as make the largest smaller.
    """
    shards = [1] * len(counts)
    spare = total_shards - len(counts)

    def slowest(index: int) -> int:
        package, count = counts[index]
        return critical_seconds(package, largest_shard(count, shards[index]))

    def next_split(index: int) -> int:
        count = counts[index][1]
        size = largest_shard(count, shards[index])
        return largest_shard(count, size - 1) - shards[index] if size > 1 else spare + 1

    while spare:
        by_time = sorted(range(len(counts)), key=slowest, reverse=True)
        chosen = next((index for index in by_time if next_split(index) <= spare), None)
        more = spare if chosen is None else next_split(chosen)
        shards[by_time[0] if chosen is None else chosen] += more
        spare -= more
    return shards


def warn_of_a_critical_shard_over_the_limit(
    counts: list[tuple[str, int]], shards: list[int]
) -> None:
    seconds, package = max(
        (critical_seconds(package, largest_shard(count, split)), package)
        for (package, count), split in zip(counts, shards, strict=True)
    )
    print(
        f"rust mutants: the slowest critical shard takes about {seconds} of "
        f"{CRITICAL_NIGHT_LIMIT_SECONDS} s, in {package}"
    )
    if seconds > CRITICAL_NIGHT_LIMIT_SECONDS:
        print("rust mutants: that does not fit a night, raise CRITICAL_NIGHT_SHARDS")


def blocking_shard_assignments(
    workspaces: list[str],
    selected_packages: list[str] | None,
    total_shards: int,
) -> list[list[tuple[str, str, list[str], Shard]]]:
    """Partition blocking (workspace, package) groups across `total_shards` slots.

    When there are enough shards for all packages, each shard holds one, so a nightly critical job
    builds one crate and runs one baseline. A package with slow tests gets smaller shards.
    """
    guarded = survivor_policy().guarded_files(ROOT, workspaces)
    specs: list[tuple[str, str, list[str], int]] = []
    for workspace in workspaces:
        by_package: dict[str, set[str]] = {}
        counts: Counter[str] = Counter()
        for mutant in listed_mutants(workspace):
            package, file = mutant["package"], mutant["file"]
            if selected_packages and package not in selected_packages:
                continue
            if fails_the_run(f"{workspace}/{file}", guarded):
                by_package.setdefault(package, set()).add(file)
                counts[package] += 1
        for package in sorted(by_package):
            specs.append((workspace, package, sorted(by_package[package]), counts[package]))
    if not specs:
        return []
    assignments: list[list[tuple[str, str, list[str], Shard]]] = [[] for _ in range(total_shards)]
    if len(specs) > total_shards:
        for index, (workspace, package, files, _) in enumerate(specs):
            assignments[index % total_shards].append((workspace, package, files, Shard(1, 1)))
        return assignments
    counts = [(package, count) for _, package, _, count in specs]
    slots = shards_by_time(counts, total_shards)
    if total_shards == CRITICAL_NIGHT_SHARDS:
        warn_of_a_critical_shard_over_the_limit(counts, slots)
    cursor = 0
    for (workspace, package, files, _), count in zip(specs, slots, strict=True):
        for local in range(1, count + 1):
            assignments[cursor].append((workspace, package, files, Shard(local, count)))
            cursor += 1
    return assignments


def rust_full(arguments: argparse.Namespace) -> int:
    started = time.monotonic()
    default_limit = (
        CRITICAL_NIGHT_LIMIT_SECONDS
        if arguments.blocking_only and arguments.nightly_job
        else (NIGHT_LIMIT_SECONDS if arguments.nightly_job else None)
    )
    limit = arguments.time_limit or default_limit
    budget = Budget(limit) if limit else None
    shards = selected_shards(arguments)
    stopped = Event()
    if arguments.blocking_only:
        assignments = blocking_shard_assignments(
            list(arguments.workspace), arguments.package, shards[0].total
        )
        if not assignments:
            raise SystemExit("mutants: the selected packages have no mutants")
        shard_runs = [
            ShardRun(
                shard,
                [
                    CargoRun(
                        workspace,
                        package,
                        f"shard-{place}",
                        ROOT / STATE / f"full-{workspace}-{place}" / package,
                        [
                            *(part for file in files for part in ("--file", file)),
                            "--shard",
                            local_shard.argument,
                            *arguments.extra,
                        ],
                        stopped=stopped,
                    )
                    for workspace, package, files, local_shard in assignments[shard.number - 1]
                ],
            )
            for place, shard in enumerate(shards, start=1)
        ]
    else:
        package_specs = [
            (workspace, package)
            for workspace in arguments.workspace
            for package in mutated_crates(listed_mutants(workspace))
            if not arguments.package or package in arguments.package
        ]
        if not package_specs:
            raise SystemExit("mutants: the selected packages have no mutants")
        shard_runs = [
            ShardRun(
                shard,
                [
                    CargoRun(
                        workspace,
                        package,
                        f"shard-{place}",
                        ROOT / STATE / f"full-{workspace}-{place}" / package,
                        ["--shard", shard.argument, *arguments.extra],
                        stopped=stopped,
                    )
                    for workspace, package in package_specs
                ],
            )
            for place, shard in enumerate(shards, start=1)
        ]
    try:
        with (
            shared_servers() as servers,
            ThreadPoolExecutor(max_workers=len(shards)) as pool,
        ):
            try:
                list(pool.map(lambda run: run.test(servers, budget, stopped), shard_runs))
            finally:
                stopped.set()
    finally:
        for shard_run in shard_runs:
            shard_run.report()
            shard_run.delete_builds()
    if timing := package_timing(shard_runs):
        narrowed = bool(arguments.package or arguments.extra)
        store_timing(ROOT / STATE, "rust", timing | ({"scope": PARTIAL} if narrowed else {}))
    verdict = rust_verdict(
        [run for shard_run in shard_runs for run in shard_run.runs],
        [status for shard_run in shard_runs for status in shard_run.statuses],
    )
    print(f"rust mutants: ran in {time.monotonic() - started:.0f} s")
    note_tested([run for shard_run in shard_runs for run in shard_run.runs])
    return verdict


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


def changed_lines(base: str) -> Ranges:
    """Added or changed line ranges per TypeScript source file, grouped by package directory."""
    eligible = set(mutated_packages())
    changes: Ranges = {}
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


def environment_without_summary() -> dict[str, str]:
    """Vitest on GitHub Actions appends a report of each test run, so of each mutant, to the job
    summary, and GitHub drops a summary over its size limit."""
    return {name: value for name, value in os.environ.items() if name != SUMMARY_VARIABLE}


def run_turbo_mutate(
    packages: list[str], stryker_args: list[str], deadline: float | None = None
) -> int | None:
    install_stryker()
    for package in packages:
        if again := prepare_saved_results(ROOT, package):
            print(f"ts mutants: {package} tests {again} survivors at module level again")
    filters = [f"--filter=./packages/{package}" for package in packages]
    command = [
        "corepack",
        "pnpm",
        "exec",
        "turbo",
        "run",
        "mutate",
        "--concurrency=2",
        "--continue",
        *filters,
    ]
    try:
        with running_process(
            [*command, "--", *stryker_args],
            interrupt,
            cwd=ROOT / TYPESCRIPT,
            env=environment_without_summary(),
            start_new_session=True,
        ) as process:
            return wait_until(process, deadline)
    finally:
        shutil.rmtree(ROOT / STRYKER_SANDBOXES, ignore_errors=True)


def stryker_policy(packages: list[str]) -> list[str]:
    return [
        argument
        for package in packages
        for argument in ("--stryker", f"{PACKAGES / package}={stryker_report(package)}")
    ]


def mutate_argument(files: dict[str, list[tuple[int, int]]]) -> str:
    return ",".join(
        f"{name}:{start}-{end}" for name, spans in files.items() for start, end in spans
    )


def ts_candidates(changes: Ranges) -> list[Candidate]:
    found = []
    for package, files in changes.items():
        for name, spans in files.items():
            path = (PACKAGES / package / name).as_posix()
            digest = hashlib.sha256((ROOT / path).read_bytes()).hexdigest()
            argument = mutate_argument({name: spans})
            blocks = fails_the_run(path, set())
            # The argument as package keeps every file in a batch of its own.
            found.append(
                Candidate(argument, package, f"{digest} {package} {argument}", blocks, argument)
            )
    return found


def ts_batch(
    candidates: list[Candidate], number: int, budget: Budget, record: Callable[[Batch], None]
) -> None:
    (candidate,) = candidates
    report = stryker_report(candidate.group)
    report.unlink(missing_ok=True)
    started = time.monotonic()
    status = run_turbo_mutate([candidate.group], ["--mutate", candidate.name], budget.ends)
    record(ts_results(candidate, number, status, time.monotonic() - started))


def ts_results(candidate: Candidate, number: int, status: int | None, seconds: float) -> Batch:
    package = candidate.group
    report = stryker_report(package)
    if status != 0:
        return Batch(status, tested=tested_mutants(ROOT, package))
    if not report.is_file():
        return Batch(status, finished={candidate.key})
    kept = ROOT / STATE / f"budget-ts-{number}.json"
    kept.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(report, kept)
    files = json.loads(kept.read_text()).get("files", {})
    statuses = [mutant.get("status") for entry in files.values() for mutant in entry["mutants"]]
    survived = survivor_policy().STRYKER_SURVIVED & set(statuses)
    return Batch(
        status,
        finished={candidate.key},
        retest={candidate.key} if candidate.blocks and survived else set(),
        seconds=[seconds / len(statuses) for _ in statuses],
        tested=sum(status not in UNTESTED for status in statuses),
        policy=["--stryker", f"{PACKAGES / package}={kept}"],
    )


def ts_diff(arguments: argparse.Namespace) -> int:
    started = time.monotonic()
    base = merge_base(arguments.base)
    changes = changed_lines(base)
    lines = sum(
        end - start + 1
        for files in changes.values()
        for ranges in files.values()
        for start, end in ranges
    )
    timing = full_timing(load_timing(ROOT / STATE).get("ts", {}))
    found = estimate(lines * timing.get("mutants_per_line", 0), timing)
    print(f"ts mutants: {lines} changed source lines in {sorted(changes)} since {base[:12]}")
    if lines == 0:
        note("empty the branch changes no line that has mutants")
        return 0
    if not arguments.no_budget:
        budget = arguments.budget or budget_seconds()["later"]
        if found.seconds is None or (arguments.no_defer and not found.fits(budget)):
            candidates = ts_candidates(changes)
            kept = Build(ROOT / STATE / "ts", ROOT / STRYKER_SANDBOXES)
            run = BudgetedRun("ts", candidates, ts_batch, "make ts-mutants-diff", "files", kept)
            return run.run(arguments.budget)
        if not found.fits(budget):
            defer("ts", found, budget, "make ts-mutants-diff")
            return 0
    failed = False
    for package, files in changes.items():
        failed |= run_turbo_mutate([package], ["--mutate", mutate_argument(files)]) != 0
    print(f"ts mutants: ran in {time.monotonic() - started:.0f} s")
    note(f"checked {lines} changed source lines")
    return 1 if failed else survivors(stryker_policy(sorted(changes)))


def source_lines(package: str, report: dict) -> int:
    directory = ROOT / PACKAGES / package
    return sum(
        len([line for line in (directory / name).read_text().splitlines() if line.strip()])
        for name in report.get("files", {})
        if (directory / name).is_file()
    )


def parse_shard_spec(spec: str) -> tuple[int, int]:
    index_str, separator, total_str = spec.partition("/")
    if not separator or "/" in total_str or not index_str.isdigit() or not total_str.isdigit():
        raise SystemExit(f"mutants: invalid --shard {spec!r}; expected K/N with 1 <= K <= N")
    index, total = int(index_str), int(total_str)
    if total < 1 or index < 1 or index > total:
        raise SystemExit(f"mutants: invalid --shard {spec!r}; expected 1 <= K <= N")
    return index, total


def ts_package_lines(package: str) -> int:
    src = ROOT / PACKAGES / package / "src"
    if not src.is_dir():
        return 0
    total = 0
    for path in src.rglob("*.ts*"):
        if not path.is_file() or path.suffix not in {".ts", ".tsx"}:
            continue
        relative = path.relative_to(ROOT / PACKAGES / package).as_posix()
        if TS_SKIPPED.search(relative) or relative.endswith((".spec.ts", ".spec.tsx")):
            continue
        total += sum(1 for line in path.read_text(encoding="utf-8").splitlines() if line.strip())
    return total


def stryker_seconds(package: str) -> float:
    measured = STRYKER_SECONDS.get(package)
    return ts_package_lines(package) * STRYKER_SECONDS_PER_LINE if measured is None else measured


def shard_ts_packages(packages: list[str], index: int, total: int) -> list[str]:
    weights = {pkg: stryker_seconds(pkg) for pkg in packages}
    ranked = sorted(packages, key=lambda pkg: (-weights[pkg], pkg))
    bins: list[tuple[float, list[str]]] = [(0, []) for _ in range(total)]
    for pkg in ranked:
        weight = weights[pkg]
        slot = min(range(total), key=lambda i: (bins[i][0], i))
        bins[slot] = (bins[slot][0] + weight, [*bins[slot][1], pkg])
    return sorted(bins[index - 1][1])


def ts_restore(arguments: argparse.Namespace) -> int:
    index, total = parse_shard_spec(arguments.shard)
    packages = shard_ts_packages(mutated_packages(), index, total)
    restore(ROOT, os.environ["GH_REPO"], index, total, packages)
    return 0


def write_job_summary(title: str, reports: dict[str, dict], untested: dict[str, int]) -> None:
    path = os.environ.get(SUMMARY_VARIABLE)
    if not path:
        return
    survived = [
        f"{survivor.path}:{survivor.line}: {survivor.description}"
        for package, report in reports.items()
        for survivor in survivor_policy().stryker_survivors(report, f"{PACKAGES / package}")
    ]
    with Path(path).open("a", encoding="utf-8") as output:
        output.write(job_summary(title, reports, untested, survived))


MAX_UNFINISHED_STRYKER_RUNS = 3


def load_unfinished_runs(state: Path) -> dict[str, int]:
    raw = load_timing(state).get("ts_unfinished_runs", {})
    return {name: int(count) for name, count in raw.items()} if isinstance(raw, dict) else {}


def store_unfinished_runs(state: Path, runs: dict[str, int]) -> None:
    timing = load_timing(state)
    timing["ts_unfinished_runs"] = runs
    state.mkdir(parents=True, exist_ok=True)
    (state / TIMING).write_text(json.dumps(timing, indent=2, sort_keys=True) + "\n")


def ts_full(arguments: argparse.Namespace) -> int:
    packages = arguments.package or mutated_packages()
    title = "ts mutants"
    limit = math.inf
    if arguments.shard:
        index, total = parse_shard_spec(arguments.shard)
        packages = shard_ts_packages(packages, index, total)
        title = f"ts mutants: shard {index} of {total}"
        limit = STRYKER_SHARD_LIMIT_SECONDS
    had_incremental = any(saved_results(ROOT, package) for package in packages)
    for package in packages:
        stryker_report(package).unlink(missing_ok=True)
    started = time.monotonic()
    stryker_args = ["--force"] if arguments.force else []
    status = run_turbo_mutate(packages, stryker_args, started + limit)
    elapsed = time.monotonic() - started
    reports = {
        package: json.loads(stryker_report(package).read_text())
        for package in packages
        if stryker_report(package).is_file()
    }
    mutants = sum(
        len(entry.get("mutants", []))
        for report in reports.values()
        for entry in report.get("files", {}).values()
    )
    lines = sum(source_lines(package, report) for package, report in reports.items())
    unfinished = [] if status == 0 else [name for name in packages if name not in reports]
    untested = {package: saved_results(ROOT, package) for package in unfinished}
    tested = {package: tested_mutants(ROOT, package) for package in unfinished}
    runs = load_unfinished_runs(ROOT / STATE)
    for package in reports:
        runs.pop(package, None)
    for package in unfinished:
        runs[package] = runs.get(package, 0) + 1
    store_unfinished_runs(ROOT / STATE, runs)
    timed = status == 0 if arguments.force else status in (0, None) and not had_incremental
    if timed and mutants and lines:
        entry = {
            "seconds_per_mutant": elapsed / (mutants + sum(untested.values())),
            "mutants_per_line": mutants / lines,
            "mutants": mutants,
        }
        store_timing(ROOT / STATE, "ts", entry | ({"scope": PARTIAL} if arguments.package else {}))
    note(f"checked {mutants} mutants")
    blocked = survivors(stryker_policy(packages))
    write_job_summary(title, reports, untested)
    if status == 0:
        return blocked
    reason = f"was cut off after {elapsed / 60:.0f} minutes" if status is None else "failed"
    summary_line = f"{title} {reason}. {len(reports)} of {len(packages)} packages are finished"
    if status is None:
        print(f"::warning::{summary_line}")
    else:
        print(summary_line)
    for package, saved in untested.items():
        print(
            f"NOT FINISHED {package}: {tested[package]} mutants tested, "
            f"{saved} results saved, run {runs[package]} of {MAX_UNFINISHED_STRYKER_RUNS}, "
            "the next run tests the rest"
        )
    if status is not None:
        return 1
    made_progress = bool(reports) or any(count > 0 for count in tested.values())
    saved_any = bool(reports) or any(saved > 0 for saved in untested.values())
    stalled = [package for package in unfinished if runs[package] > MAX_UNFINISHED_STRYKER_RUNS]
    if not made_progress or not saved_any or stalled:
        if stalled:
            print(
                f"{title}: unfinished for more than {MAX_UNFINISHED_STRYKER_RUNS} runs: "
                f"{', '.join(stalled)}"
            )
        return 1
    return blocked


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for name, handler in (("rust-diff", rust_diff), ("ts-diff", ts_diff)):
        diff = commands.add_parser(name, help="mutate the lines changed since BASE")
        diff.add_argument("--base", help="defaults to the merge base with origin/main")
        diff.add_argument("--budget", type=float, help=f"seconds; default [quality.{BUDGET_KEY}]")
        diff.add_argument("--no-budget", action="store_true", help="run whatever the estimate")
        diff.add_argument(
            "--no-defer",
            action="store_true",
            help="test up to --budget instead of deferring when the estimate is over budget",
        )
        diff.set_defaults(handler=handler)
    full = commands.add_parser("rust-full", help="mutate both Cargo workspaces")
    part = full.add_mutually_exclusive_group()
    part.add_argument(
        "--shard",
        type=int,
        metavar="N",
        help="run only this shard number of the nightly cycle",
    )
    part.add_argument(
        "--nightly-job",
        type=int,
        help="run the shard the date gives this nightly job",
    )
    full.add_argument(
        "--blocking-only",
        action="store_true",
        help=(
            f"mutate only proof-guarded and kernel files on the "
            f"{CRITICAL_NIGHTS}-night critical cycle"
        ),
    )
    full.add_argument(
        "--date", type=date.fromisoformat, help="date for --nightly-job; default today in UTC"
    )
    full.add_argument(
        "--time-limit",
        type=float,
        help=f"seconds until the run stops; default {NIGHT_LIMIT_SECONDS} with --nightly-job",
    )
    full.add_argument("--workspace", action="append", choices=RUST_WORKSPACES)
    full.add_argument("--package", action="append", help="crate name")
    full.add_argument("extra", nargs="*", help="arguments for cargo mutants, after --")
    full.set_defaults(handler=rust_full)
    typescript = commands.add_parser("ts-full", help="mutate every package with a mutate script")
    typescript.add_argument("--package", action="append", help="package directory name")
    typescript.add_argument(
        "--shard",
        metavar="K/N",
        help="run only shard K of N (1-indexed) of the TypeScript packages",
    )
    typescript.add_argument(
        "--force",
        action="store_true",
        help="ignore Stryker's incremental cache and re-mutate every file",
    )
    typescript.set_defaults(handler=ts_full)
    earlier = commands.add_parser(
        "ts-restore", help="fetch the newest nightly Stryker results of a shard with gh"
    )
    earlier.add_argument("--shard", metavar="K/N", required=True)
    earlier.set_defaults(handler=ts_restore)
    arguments = parser.parse_args(argv)
    if arguments.command == "rust-full" and not arguments.workspace:
        arguments.workspace = list(RUST_WORKSPACES)
    signal.signal(signal.SIGTERM, raise_interrupt)
    if signal.getsignal(signal.SIGHUP) != signal.SIG_IGN:
        signal.signal(signal.SIGHUP, raise_interrupt)
    try:
        return arguments.handler(arguments)
    except KeyboardInterrupt:
        print("mutants: interrupted; the results so far are kept", file=sys.stderr)
        return INTERRUPTED_EXIT


def raise_interrupt(_signum: int, _frame: object) -> None:
    raise KeyboardInterrupt


if __name__ == "__main__":
    sys.stdout.reconfigure(line_buffering=True)
    sys.exit(main())
