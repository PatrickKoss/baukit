#!/usr/bin/env python3
"""Run mutation tests: cargo-mutants for the Cargo workspaces, Stryker for the TypeScript packages.

`rust-diff` and `ts-diff` mutate only the lines changed since BASE. Once a full run has stored its
per-mutant time in .ci-gate/mutants/timing.json, an estimate over the budget runs nothing and prints
"deferred to nightly" with the make target that runs the diff by hand without a budget.

Without the timing of a full run they test changed lines until the budget is used up, build
included, store the timing they measured and print how many are left. Files whose survivors fail the
run go first. .ci-gate/mutants/progress.json records what was tested, so the next run continues with
the rest. The budgets come from `[quality.mutants_budget_seconds]` in scripts/ci-gate.toml:
`first_run` until one mutant was tested, `later` after that. The second run in a row that tests no
mutant fails. The nightly full run covers the lines no branch changed.

`rust-full` and `ts-full` mutate everything and refresh the timing file. The nightly workflow has
too little time for every Rust mutant, so `rust-full --nightly-job J` runs one of NIGHT_SHARDS
shards, picked by the date alone: each shard runs once per cycle. Only a shard that tested all its
mutants stores its timing, per package. `rust-full --shard N` runs one of these shards by hand.

cargo-mutants runs in a copy of the repository under the workspace's target/mutants, because the
tests of several crates read files outside their workspace (fixtures/, models/, templates/). Each
shard has its own copy and build directory, so shards run side by side.

In `rust/` the tests behind `#[ignore]` run too, against one PostgreSQL server that starts with the
first test run and goes when the script ends. Each package gets a cargo-mutants call of its own,
with the features scripts/rust-test-features.py names for it. That list leaves out
`trace-validation`, so a mutant behind it is never compiled. When a mutant survives in a proof or
kernel file that has such code, a second call tests it with the feature on, and that result counts.

What the package's own tests miss then faces the tests of every package in the workspace, in one
last call with the test timeout that cargo-mutants measures on them. That result counts too. Within
a budget these mutants go last, and a run names each one it had no time for.

A failing test counts only when it passes without the mutant. After each cargo-mutants call the
tests that failed run again on the unmutated code, twice, against the server the mutants used. A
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
import shutil
import signal
import subprocess
import sys
import time
import tomllib
from collections import Counter
from collections.abc import Callable, Iterable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field, replace
from datetime import UTC, date, datetime
from functools import cache, partial
from itertools import groupby
from pathlib import Path
from threading import Event
from types import ModuleType

sys.path.append(str(Path(__file__).resolve().parents[1] / "templates/backend/scripts"))
from process_runner import run_process, start_process
from shared_postgres import URL_VARIABLE, SharedPostgres, remove_leftover_containers
from step_count import environment_without_counts, note

ROOT = Path(__file__).resolve().parents[1]
SETTINGS = Path("scripts", "ci-gate.toml")
BUDGET_KEY = "mutants_budget_seconds"
PARTIAL = "partial"
PROGRESS = "progress.json"
NODE_MODULES = "node_modules"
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
TARGET_DIR_VARIABLE = "BAUKIT_MUTANTS_TARGET_DIR"
WORKSPACE_TARGET_VARIABLE = "BAUKIT_MUTANTS_USE_WORKSPACE_TARGET"
TIMING = "timing.json"
FULL_SHARDS = 2
NIGHT_JOBS = 12
NIGHT_SHARDS = 144
NIGHTS = NIGHT_SHARDS // NIGHT_JOBS
CRITICAL_NIGHT_JOBS = 4
CRITICAL_NIGHT_SHARDS = 84
CRITICAL_NIGHTS = CRITICAL_NIGHT_SHARDS // CRITICAL_NIGHT_JOBS
# Ends before the 360 minutes of the nightly job, so the run can still say what it left out.
NIGHT_LIMIT_SECONDS = 330 * 60
CRITICAL_NIGHT_LIMIT_SECONDS = 15 * 60
# cargo-mutants skips #[cfg(test)], not #[cfg(kani)]; proof-mutants.py tests Kani proofs.
KANI_PROOFS_EXCLUDE = ("--exclude-re", r"\bproofs::")
# cargo-mutants: 0 all caught, 2 missed mutants, 3 timeouts. Survivors are the policy's call.
CARGO_FINISHED = {0, 2, 3}
# What cargo-mutants exits with when the unmutated tests fail.
BASELINE_FAILED = 4
# A test that fails on every second run only shows that when it runs twice.
UNMUTATED_RUNS = 2
# How far the unmutated run may pass the deadline.
UNMUTATED_GRACE_SECONDS = 60
NEXTEST_TEST_RUN_FAILED = 100
NEXTEST_BUILD_FAILED = 101
ANSI_STYLE = re.compile(r"\x1b\[[0-9;]*m")
# nextest aligns a status to 12 columns. It indents what a test printed, so that never matches.
TEST_STATUS = re.compile(
    r"^(?=.{12} \[) *(?P<status>[A-Z][A-Z0-9 +-]*?) \[[ >\d.]+s\] "
    r"(?:\[ *\d+/\d+\] )?(?:\( *\d+/\d+\) )?(?P<binary>\S+) (?P<test>\S+)$",
    re.MULTILINE,
)
TEST_PASSED = {"PASS", "LEAK"}
TEST_FAILED = re.compile(r"FAIL|FAIL \+ LEAK|XFAIL|LEAK-FAIL|TIMEOUT|ABORT.*|SIG[A-Z0-9]+")
TS_SOURCE = re.compile(r"^typescript/packages/(?P<package>[^/]+)/(?P<file>src/.+\.tsx?)$")
TS_SKIPPED = re.compile(r"\.test\.tsx?$|\.d\.ts$|/test-support(?:/|\.tsx?$)")
# Package directory, then source file, to its changed line ranges.
Ranges = dict[str, dict[str, list[tuple[int, int]]]]
# nextest's binary id and the name of the test in it.
Test = tuple[str, str]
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
    tested_against_workspace: int = 0
    built: bool = False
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
    note("empty the mutants take longer than the budget of this step")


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


def stop(process: subprocess.Popen) -> None:
    owns_group = os.getpgid(process.pid) == process.pid
    if owns_group:
        os.killpg(process.pid, signal.SIGINT)
    else:
        process.send_signal(signal.SIGINT)
    with contextlib.suppress(subprocess.TimeoutExpired):
        process.wait(STOP_GRACE_SECONDS)
    with contextlib.suppress(ProcessLookupError):
        if owns_group:
            os.killpg(process.pid, signal.SIGKILL)
        else:
            process.kill()


def wait_until(
    process: subprocess.Popen, deadline: float | None, stopped: Event | None = None
) -> int | None:
    """The exit status, or None after stopping the process at the deadline or once `stopped` is set.

    SIGINT makes cargo-mutants stop its build or test and keep the outcomes it has written. Only the
    main thread sees an interrupt, so a wait in another thread needs `stopped`.
    """
    ends = math.inf if deadline is None else deadline
    try:
        while True:
            left = max(0.0, ends - time.monotonic())
            with contextlib.suppress(subprocess.TimeoutExpired):
                return process.wait(min(left, STOP_POLL_SECONDS))
            if left <= STOP_POLL_SECONDS or (stopped is not None and stopped.is_set()):
                stop(process)
                return None
    except BaseException:
        stop(process)
        raise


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
    """Tests candidates batch by batch until a deadline and records each batch as it ends.

    A mutant that its own package misses goes to the end of the queue, for the tests of the whole
    workspace.
    """

    language: str
    pending: list[Candidate]
    run_batch: Callable[[list[Candidate], int, float, Callable[[Batch], None]], None]
    command: str
    unit: str
    tested: int = 0
    tested_against_workspace: int = 0
    built: bool = False
    failed: bool = False
    seconds: list[float] = field(default_factory=list)
    policy: list[str] = field(default_factory=list)
    done: set[str] = field(default_factory=set)
    empty_runs: int = 0

    def run(self, started: float, override: float | None) -> int:
        state = ROOT / STATE
        stored = load_progress(state).get(self.language, {})
        self.empty_runs = stored.get("empty_runs", 0)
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
        timed = self.language in load_timing(state) and self.empty_runs == 0
        budget = override or budget_seconds()["later" if timed else "first_run"]
        print(
            f"{self.language} mutants: no timing from a full run yet; testing for up to "
            f"{budget:.0f} s"
        )
        self.run_until(started + budget)
        return self.report(time.monotonic() - started)

    def run_until(self, deadline: float) -> None:
        number = 0
        while self.pending and not self.failed and time.monotonic() < deadline:
            number += 1
            self.run_batch(self.next_batch(), number, deadline, self.record)

    def next_batch(self) -> list[Candidate]:
        first = self.pending[0]
        batch = []
        for item in self.pending[:BATCH_MUTANTS]:
            if batch_key(item) != batch_key(first):
                break
            batch.append(item)
        return batch

    def record(self, batch: Batch) -> None:
        self.failed = batch.status is not None and (
            batch.status not in CARGO_FINISHED or not batch.finished | batch.missed
        )
        self.built |= batch.built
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
        settled = batch.finished | batch.missed
        self.pending = [item for item in self.pending if item.key not in settled] + again
        if self.tested:
            self.empty_runs = 0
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
            "empty_runs": self.empty_runs,
        }
        progress = {**load_progress(state), self.language: entry}
        staged = state / f"{PROGRESS}.{self.language}.tmp"
        staged.write_text(json.dumps(progress, indent=2, sort_keys=True) + "\n")
        staged.replace(state / PROGRESS)

    def report(self, seconds: float) -> int:
        status = survivors(self.policy) if self.policy else 0
        if self.failed:
            return 1
        waiting = [item.name for item in self.pending if item.missed_by_package]
        if self.tested == 0 and len(self.pending) > len(waiting):
            return self.report_empty_run(seconds)
        report_untested(waiting)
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
        else:
            note("empty the budget ended before the next batch finished")
        note(f"skipped {len(self.pending)} {self.unit} left for the next run")
        return status

    def report_empty_run(self, seconds: float) -> int:
        self.empty_runs += 1
        self.store_progress()
        failed = self.empty_runs >= RUNS_WITHOUT_A_MUTANT
        if failed:
            print(
                f"{self.language} mutants: {self.empty_runs} runs in a row tested no mutant. Run "
                f"`{self.command}` once, or raise first_run in [quality.{BUDGET_KEY}] of "
                f"{SETTINGS}; the build continues where it stopped"
            )
        unfinished = "first mutant" if self.built else "build"
        print(
            f"{self.language} mutants: 0 mutants tested, {unfinished} not finished after "
            f"{seconds:.0f} s"
        )
        note("empty the budget ended before the first mutant")
        note(f"skipped {len(self.pending)} {self.unit} left for the next run")
        return int(failed)


# cargo-mutants


def sync_copy(copy: Path) -> None:
    """Make `copy` hold the worktree's tracked and untracked files, writing only what changed.

    Tests of the repository itself read links and modes too, so the copy keeps both.
    """
    names = git("ls-files", "-z", "--cached", "--others", "--exclude-standard").split("\0")
    wanted = {name for name in names if name and is_file_or_link(ROOT / name)}
    if copy.is_dir():
        for path in copied_entries(copy):
            if path.relative_to(copy).as_posix() not in wanted:
                path.unlink()
    for name in wanted:
        source, target = ROOT / name, copy / name
        if same_file(source, target):
            continue
        target.parent.mkdir(parents=True, exist_ok=True)
        target.unlink(missing_ok=True)
        shutil.copy(source, target, follow_symlinks=False)
    link_node_modules(copy, wanted)


def copied_entries(tree: Path) -> list[Path]:
    """Files and links in `tree`, without the linked `node_modules` folders and what they hold."""
    entries = []
    for directory, folders, files in os.walk(tree):
        here = Path(directory)
        links = [name for name in folders if name != NODE_MODULES and (here / name).is_symlink()]
        entries += [here / name for name in files + links]
    return entries


def link_node_modules(tree: Path, wanted: set[str]) -> None:
    """Link each installed `node_modules` next to a listed package.json, so tests can run node."""
    for name in wanted:
        if Path(name).name != "package.json":
            continue
        installed = (ROOT / name).parent / NODE_MODULES
        link = (tree / name).parent / NODE_MODULES
        if installed.is_dir() and not link.is_symlink():
            link.symlink_to(installed, target_is_directory=True)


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

    @property
    def copy(self) -> Path:
        return ROOT / self.workspace / "target" / "mutants" / self.label / "copy"


def shared_postgres() -> SharedPostgres:
    command = ["sh", "scripts/shared-postgres.sh", f"baukit-mutants-postgres-{os.getpid()}"]
    return SharedPostgres(command, ROOT)


def policy_tools() -> dict[str, str]:
    """Install what the policy_check tests run. The copy has no .tools, so they get this one."""
    install = ["scripts/install-deploy-tools.sh", "--only", "helm,kustomize,kyverno"]
    run_process(["bash", *install], cwd=ROOT, check=True)
    return {"BAUKIT_TOOLS_DIR": os.environ.get("BAUKIT_TOOLS_DIR", str(ROOT / ".tools"))}


def cargo_target_dir(run: CargoRun) -> Path:
    if os.environ.get(WORKSPACE_TARGET_VARIABLE) == "1" and run.label in ("diff", "shard-1"):
        return ROOT / run.workspace / "target"
    override = os.environ.get(TARGET_DIR_VARIABLE, "").strip()
    if override and run.label in ("diff", "shard-1"):
        return Path(override).expanduser().resolve() / run.workspace
    return run.copy.with_name("build")


def run_cargo_mutants(
    database: SharedPostgres, run: CargoRun, deadline: float | None = None
) -> int | None:
    workspace, copy = run.workspace, run.copy
    sync_copy(copy)
    shutil.rmtree(run.output, ignore_errors=True)
    run.output.parent.mkdir(parents=True, exist_ok=True)
    environment = {**environment_without_counts(), "CARGO_TARGET_DIR": str(cargo_target_dir(run))}
    if workspace == DATABASE_WORKSPACE:
        address = database.url(deadline)
        if address is None:
            print("mutants: the shared PostgreSQL server was not ready in time", file=sys.stderr)
            return None
        environment[URL_VARIABLE] = address
    if workspace == POLICY_WORKSPACE:
        environment.update(policy_tools())
    if run.package is None:
        selection = [*run.filters, *workspace_test_arguments(workspace)]
    else:
        features = test_features(workspace, run.package, run.left_out)
        selection = ["--package", run.package, *features, *run.filters]
    tasks = ["--jobserver-tasks", jobserver_tasks()]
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
    confirmed = False
    try:
        with start_process(command, cwd=copy / workspace, env=environment) as process:
            status = wait_until(process, deadline, run.stopped)
        if status is not None and status not in CARGO_FINISHED:
            tests = run.package or "the workspace"
            print(f"mutants: cargo mutants for {tests} exited {status}", file=sys.stderr)
        without_mutants = confirm_caught(run, environment, deadline)
        confirmed = True
    finally:
        if not confirmed:
            drop_outcomes_of(run, [name_of(outcome) for outcome in caught_outcomes(run)])
        if workspace == DATABASE_WORKSPACE:
            remove_leftover_containers(copy)
    return status if without_mutants == 0 else without_mutants


@dataclass(frozen=True)
class Caught:
    """Why cargo-mutants calls a mutant caught: the tests that failed, or a build that did."""

    command: list[str]
    failed: set[Test]
    build_failed: bool


def test_results(log: str) -> tuple[set[Test], set[Test]]:
    """The tests that passed and those that failed in nextest's output, by binary id and name."""
    passed, failed = set(), set()
    for line in TEST_STATUS.finditer(ANSI_STYLE.sub("", log)):
        test = (line["binary"], line["test"])
        if line["status"] in TEST_PASSED:
            passed.add(test)
        elif TEST_FAILED.fullmatch(line["status"]):
            failed.add(test)
    return passed, failed


def caught_outcomes(run: CargoRun) -> list[dict]:
    path = cargo_outcomes(run.output)
    if not path.is_file():
        return []
    outcomes = json.loads(path.read_text()).get("outcomes", [])
    return [outcome for outcome in outcomes if outcome.get("summary") == "CaughtMutant"]


def name_of(outcome: dict) -> str:
    return outcome["scenario"]["Mutant"]["name"]


def caught_mutants(run: CargoRun) -> dict[str, Caught]:
    logs = cargo_outcomes(run.output).parent
    found = {}
    for outcome in caught_outcomes(run):
        tests = outcome["phase_results"][-1]
        log = (logs / outcome["log_path"]).read_text(errors="replace")
        found[name_of(outcome)] = Caught(
            tests["argv"],
            test_results(log)[1],
            tests["process_status"] == {"Failure": NEXTEST_BUILD_FAILED},
        )
    return found


def confirm_caught(
    run: CargoRun, environment: dict[str, str], deadline: float | None
) -> int | None:
    """Drop the verdict of each caught mutant whose failing tests also fail without it.

    Returns 0 when the unmutated code passes, BASELINE_FAILED when it does not, and None when the
    time ran out.
    """
    caught = caught_mutants(run)
    if not caught:
        return 0
    if run.stopped.is_set():
        drop_outcomes_of(run, caught)
        return None
    tests = {test for verdict in caught.values() for test in verdict.failed}
    status, log = run_without_mutant(
        run, next(iter(caught.values())).command, tests, environment, deadline
    )
    passed, failed = test_results(log)
    reliable = passed - failed if status is not None else set()
    built = status in (0, NEXTEST_TEST_RUN_FAILED)
    red = status != 0 or bool(failed)
    unproven = [
        name
        for name, verdict in caught.items()
        if not verdict.failed & reliable and not (verdict.build_failed and built)
    ]
    drop_outcomes_of(run, unproven)
    if status is None:
        print("mutants: no time left to run the failed tests without a mutant")
    elif red:
        print(ANSI_STYLE.sub("", log), file=sys.stderr)
        print(f"mutants: the unmutated tests failed and exited {status}; the run fails")
        for binary, test in sorted(failed):
            print(f"fails without a mutant too: {binary} {test}")
    for name in unproven:
        print(f"no verdict, no failed test is known to pass without the mutant: {name}")
    if status is None:
        return None
    return BASELINE_FAILED if red or unproven else 0


def run_without_mutant(
    run: CargoRun,
    command: list[str],
    tests: set[Test],
    environment: dict[str, str],
    deadline: float | None,
) -> tuple[int | None, str]:
    """Run `tests` on the unmutated copy with the command, server and build of the mutants."""
    sync_copy(run.copy)
    selection = [
        part
        for binary, test in sorted(tests)
        for part in ("-E", f"binary_id(={binary}) & test(={test})")
    ] or ["-E", "none()"]
    repeated = ["--no-fail-fast", "--no-tests=pass", "--stress-count", str(UNMUTATED_RUNS)]
    # cargo-mutants sets the same two for its test runs.
    insta = {"INSTA_UPDATE": "no", "INSTA_FORCE_PASS": "0"}
    ends = None if deadline is None else max(deadline, time.monotonic() + UNMUTATED_GRACE_SECONDS)
    print(f"mutants: running the {len(tests)} tests that failed again without a mutant")
    path = run.output / "unmutated.log"
    with (
        path.open("w") as log,
        start_process(
            [*command, *selection, *repeated],
            cwd=run.copy / run.workspace,
            env={**environment, **insta},
            stdout=log,
            stderr=subprocess.STDOUT,
        ) as process,
    ):
        status = wait_until(process, ends, run.stopped)
    return status, path.read_text(errors="replace")


def drop_outcomes_of(run: CargoRun, names: Iterable[str]) -> None:
    if dropped := set(names):
        drop_outcomes(cargo_outcomes(run.output), dropped)


def jobserver_tasks() -> str:
    """The step's grant of the gate's workers, or every online core outside the gate."""
    return os.environ.get("BAUKIT_GATE_WORKERS") or str(os.cpu_count() or 1)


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


def replace_outcomes(path: Path, names: set[str], second: Path) -> None:
    """Give each of `names` its outcome in `second`, or none when that run did not get to it."""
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
    path.write_text(json.dumps({**report, "outcomes": outcomes}, indent=2) + "\n")


def drop_outcomes(path: Path, names: set[str]) -> None:
    replace_outcomes(path, names, Path())


def run_with_every_feature(
    database: SharedPostgres, run: CargoRun, deadline: float | None = None
) -> int | None:
    """Run cargo-mutants, then test survivors in code behind left-out features with these on."""
    status = run_cargo_mutants(database, run, deadline)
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
        again = run_cargo_mutants(database, second, deadline)
        status = status if again in CARGO_FINISHED else again
    replace_outcomes(cargo_outcomes(run.output), set(hidden), cargo_outcomes(second.output))
    return status


def workspace_run(workspace: str, label: str, output: Path, mutants: dict[str, str]) -> CargoRun:
    return CargoRun(workspace, None, label, output, selected_by_name(mutants))


def test_missed_against_workspace(
    database: SharedPostgres,
    runs: list[CargoRun],
    deadline: float | None = None,
    *,
    blocking_only: bool = False,
) -> int | None:
    """Give what the packages of one Cargo workspace missed the tests of all of them.

    That result counts. A mutant the run did not get to loses its outcome and is reported.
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
    print(f"mutants: testing the {len(names)} missed above with the tests of all of {workspace}/")
    output = ROOT / STATE / f"workspace-{workspace}-{label}"
    second = replace(workspace_run(workspace, label, output, names), stopped=runs[0].stopped)
    shutil.rmtree(output, ignore_errors=True)
    in_time = deadline is None or time.monotonic() < deadline
    status = run_cargo_mutants(database, second, deadline) if in_time else None
    for run, found in missed:
        if not found:
            continue
        replace_outcomes(cargo_outcomes(run.output), set(found), cargo_outcomes(output))
    report_untested(names.keys() - mutants_in(output))
    return status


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
                    name, workspace, f"{digest} {name}", blocks, mutant["package"], mutant["file"]
                )
            )
    return found


def fails_the_run(path: str, guarded: set[str]) -> bool:
    policy = survivor_policy()
    return policy.blocks(policy.Survivor(path, 0, ""), guarded)


def name_pattern(name: str) -> str:
    return f"^{REGEX_SPECIAL.sub(lambda match: chr(92) + match[0], name)}$"


def rust_batch(
    database: SharedPostgres,
    candidates: list[Candidate],
    number: int,
    deadline: float,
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
    status = None
    try:
        status = test(database, run, deadline)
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
            batch.built = summary == "Success"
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
        if candidate.name in missed:
            batch.missed.add(candidate.key)
            continue
        batch.finished.add(candidate.key)
        if candidate.blocks and summary == "MissedMutant":
            batch.retest.add(candidate.key)
    return batch


def rust_diff(arguments: argparse.Namespace) -> int:
    started = time.monotonic()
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
    if not arguments.no_budget:
        budget = arguments.budget or budget_seconds()["later"]
        if found.seconds is None or (arguments.no_defer and not found.fits(budget)):
            guarded = survivor_policy().guarded_files(ROOT, list(RUST_WORKSPACES))
            candidates = rust_candidates(listed, guarded)
            with shared_postgres() as database:
                batch = partial(rust_batch, database)
                run = BudgetedRun("rust", candidates, batch, "make mutants-diff", "mutants")
                return run.run(started, arguments.budget)
        if not found.fits(budget):
            defer("rust", found, budget, "make mutants-diff")
            return 0
    runs = [
        CargoRun(
            workspace,
            package,
            "diff",
            state / f"diff-{workspace}" / package,
            ["--in-diff", str(diff)],
        )
        for workspace, diff in diffs.items()
        for package in mutated_crates(listed[workspace])
    ]
    with shared_postgres() as database:
        statuses = [run_with_every_feature(database, run) for run in runs]
        statuses += [test_missed_against_workspace(database, part) for part in by_workspace(runs)]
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

    def test(self, database: SharedPostgres, deadline: float | None, stopped: Event) -> None:
        for workspace_runs in by_workspace(self.runs):
            completed: list[CargoRun] = []
            try:
                for run in workspace_runs:
                    if stopped.is_set():
                        return
                    status = run_with_every_feature(database, run, deadline)
                    self.statuses.append(status)
                    completed.append(run)
                    if status is None:
                        break
                if stopped.is_set():
                    return
                if completed:
                    self.statuses.append(
                        test_missed_against_workspace(
                            database, completed, deadline, blocking_only=True
                        )
                    )
                if stopped.is_set():
                    return
            finally:
                for directory in {run.copy.parent for run in workspace_runs}:
                    shutil.rmtree(directory, ignore_errors=True)
            if self.statuses and self.statuses[-1] is None:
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


def blocking_shard_assignments(
    workspaces: list[str],
    selected_packages: list[str] | None,
    total_shards: int,
) -> list[list[tuple[str, str, list[str], Shard]]]:
    """Partition blocking (workspace, package) groups across `total_shards` slots.

    Each package gets shards proportional to its blocking mutant count (at least 1 when
    `len(packages) <= total_shards`), so every nightly critical job builds only one crate
    instead of running a baseline for every crate.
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
    total_mutants = sum(count for *_, count in specs)
    remaining = total_shards - len(specs)
    exact = [remaining * count / total_mutants for *_, count in specs]
    slots = [1 + int(value) for value in exact]
    order = sorted(
        range(len(specs)),
        key=lambda i: (-(exact[i] - int(exact[i])), -specs[i][3], specs[i][1]),
    )
    for index in order[: total_shards - sum(slots)]:
        slots[index] += 1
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
    deadline = started + limit if limit else None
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
            shared_postgres() as database,
            ThreadPoolExecutor(max_workers=len(shards)) as pool,
        ):
            try:
                list(pool.map(lambda run: run.test(database, deadline, stopped), shard_runs))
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


def run_turbo_mutate(
    packages: list[str], stryker_args: list[str], deadline: float | None = None
) -> int | None:
    install_stryker()
    filters = [f"--filter=./packages/{package}" for package in packages]
    command = ["corepack", "pnpm", "exec", "turbo", "run", "mutate", "--concurrency=2", *filters]
    try:
        with start_process(
            [*command, "--", *stryker_args], cwd=ROOT / TYPESCRIPT, start_new_session=True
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
    candidates: list[Candidate], number: int, deadline: float, record: Callable[[Batch], None]
) -> None:
    (candidate,) = candidates
    report = stryker_report(candidate.group)
    report.unlink(missing_ok=True)
    started = time.monotonic()
    status = run_turbo_mutate([candidate.group], ["--mutate", candidate.name], deadline)
    record(ts_results(candidate, number, status, time.monotonic() - started))


def ts_results(candidate: Candidate, number: int, status: int | None, seconds: float) -> Batch:
    package = candidate.group
    report = stryker_report(package)
    if status != 0:
        return Batch(status)
    if not report.is_file():
        return Batch(status, finished={candidate.key}, built=True)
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
        built=True,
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
            run = BudgetedRun("ts", candidates, ts_batch, "make ts-mutants-diff", "files")
            return run.run(started, arguments.budget)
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


def shard_ts_packages(packages: list[str], index: int, total: int) -> list[str]:
    ranked = sorted(packages, key=lambda pkg: (-ts_package_lines(pkg), pkg))
    bins: list[tuple[int, list[str]]] = [(0, []) for _ in range(total)]
    for pkg in ranked:
        weight = ts_package_lines(pkg)
        slot = min(range(total), key=lambda i: (bins[i][0], i))
        bins[slot] = (bins[slot][0] + weight, [*bins[slot][1], pkg])
    return sorted(bins[index - 1][1])


def ts_full(arguments: argparse.Namespace) -> int:
    packages = arguments.package or mutated_packages()
    if arguments.shard:
        index, total = parse_shard_spec(arguments.shard)
        packages = shard_ts_packages(packages, index, total)
    had_incremental = any(
        (ROOT / PACKAGES / package / "reports" / "stryker-incremental.json").is_file()
        for package in packages
    )
    started = time.monotonic()
    stryker_args = ["--force"] if arguments.force else []
    status = run_turbo_mutate(packages, stryker_args)
    elapsed = time.monotonic() - started
    mutants = lines = 0
    for package in packages:
        if stryker_report(package).is_file():
            report = json.loads(stryker_report(package).read_text())
            mutants += sum(
                len(entry.get("mutants", [])) for entry in report.get("files", {}).values()
            )
            lines += source_lines(package, report)
    if mutants and lines and (arguments.force or not had_incremental):
        entry = {
            "seconds_per_mutant": elapsed / mutants,
            "mutants_per_line": mutants / lines,
            "mutants": mutants,
        }
        store_timing(ROOT / STATE, "ts", entry | ({"scope": PARTIAL} if arguments.package else {}))
    note(f"checked {mutants} mutants")
    return 1 if status != 0 else survivors(stryker_policy(packages))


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
    arguments = parser.parse_args(argv)
    if arguments.command == "rust-full" and not arguments.workspace:
        arguments.workspace = list(RUST_WORKSPACES)
    signal.signal(signal.SIGTERM, raise_interrupt)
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
