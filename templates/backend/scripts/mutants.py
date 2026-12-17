#!/usr/bin/env python3
"""Run cargo-mutants on the backend workspace.

`diff` mutates the lines changed since BASE (default: the merge base with origin/main). Once a
`full` run has stored its per-mutant time in .mutants/timing.json, an estimate over the budget runs
nothing and prints "deferred to nightly" with `make mutants-diff`, which runs it by hand without a
budget.

Without the timing of a `full` run, `diff` tests mutants until the budget is used up, build
included, stores the timing it measured and prints how many are left. Changed lines whose survivors
fail the run go first, then the other changed lines, then the rest of the workspace.
.mutants/progress.json records the tested mutants, so the next run continues with the others. The
budgets come from `[quality.mutants_budget_seconds]` in baukit.toml: `first_run` until one mutant
was tested, `later` after that. A run that tests no mutant passes, and the next run gets `first_run`
and builds on in .mutants/target.

cargo-mutants runs the unmutated tests before it tests mutants, to check they pass and to set the
timeout. The first call that finishes them stores their time in .mutants/baseline.json. Every later
budgeted call skips them and passes the timeout cargo-mutants would set: that time times
`timeout_multiplier` of backend/.cargo/mutants.toml, at least 20 seconds. A run that ends after the
unmutated tests and before the first mutant does not count as one that tested no mutant.

Every mutant runs the whole test suite. When the budget of a `first_run` ends while the unmutated
tests still run, or the stored time of the unmutated tests is at least `first_run`, no run of the
step can test a mutant: the run passes, stores that budget in .mutants/baseline.json, and later
runs print "deferred to nightly" until `first_run` is raised above it. `full` and
`make mutants-diff` always run the unmutated tests and refresh the stored time, so the nightly run
fails when they do not pass.

`full` mutates the whole workspace, or one shard of it, and refreshes the timing file.

A survivor is a mutant no test caught. It fails the run when its file lies under a `kernels/`
directory or holds a Kani proof. Every other survivor is listed, and so is every timeout, which
fails nothing.

The backend reads files outside its workspace, such as `limits.json` at the repository root, and
cargo-mutants copies only the workspace. So each run copies the repository's tracked and
unignored files into .mutants/tree and mutates that copy in place, with a build directory in
.mutants/target that later runs reuse. Only changed files are copied again, because an old
modification time would make Cargo keep a build of mutated code. The working tree is never mutated.

The tests behind `#[ignore]` run too. With scripts/quality-gate.sh they share one PostgreSQL server
that starts with the first test run and goes when this script ends. Without it each test starts its
own. `[quality.mutants_fixtures]` in baukit.toml names more servers to share, each with a holder
command, for example `keycloak = ["python3", "backend/tests/support/fixtures.py", "keycloak"]`. The
command runs from the repository root with the first test run, prints `NAME=VALUE` lines and an
empty line, and removes its server when its stdin closes. The tests get those variables.

A mutant stops its test run at the first failing test (`--max-fail=1:immediate` in
backend/.cargo/mutants.toml), so cargo-mutants calls cargo through scripts/mutants_cargo.py, which
removes the containers and networks the stopped tests left before and after each test run. It finds
them by the `dev.baukit.test.manifest-dir` label that baukit-test puts on its containers.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import json
import math
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import time
import tomllib
from collections import defaultdict
from collections.abc import Iterator
from dataclasses import dataclass, field
from datetime import UTC, datetime
from enum import IntEnum
from pathlib import Path, PurePosixPath

from mutants_cargo import CARGO_VARIABLE, STARTED_VARIABLE, TREE_VARIABLE
from process_runner import run_process, start_process
from shared_postgres import (
    URL_VARIABLE,
    SharedFixture,
    SharedPostgres,
    remove_leftover_containers,
)
from step_count import environment_without_counts, note

ROOT = Path(__file__).resolve().parents[1]
WORKSPACE = "backend"
GATE = Path("scripts", "quality-gate.sh")
STATE = Path(".mutants")
NODE_MODULES = "node_modules"
TIMING = "timing.json"
BASELINE = "baseline.json"
MUTANTS_SETTINGS = Path(WORKSPACE, ".cargo", "mutants.toml")
# cargo-mutants 27.1.0 defaults for the timeout it sets from the unmutated tests.
DEFAULT_TIMEOUT_MULTIPLIER = 5.0
MINIMUM_TEST_TIMEOUT_SECONDS = 20
PROGRESS = "progress.json"
SETTINGS = "baukit.toml"
BUDGET_KEY = "mutants_budget_seconds"
FIXTURES_KEY = "mutants_fixtures"
CARGO_WRAPPER = Path("scripts", "mutants_cargo.py")
DEFAULT_BUDGET_SECONDS = {"first_run": 300, "later": 60}
PARTIAL = "partial"
# One cargo-mutants call tests at most this many mutants.
BATCH_MUTANTS = 200
STOP_GRACE_SECONDS = 10
# The gate stores no pass of a step that leaves this file in its log directory.
NO_STORE_SUFFIX = ".no-store"
STEP = "mutants"
INTERRUPTED_EXIT = 130
CARGO_MUTANTS = "27.1.0"
# cargo-mutants: 0 all caught, 2 missed mutants, 3 timeouts. Survivors are the policy's call.
CARGO_FINISHED = {0, 2, 3}
SURVIVED = "MissedMutant"
TIMED_OUT = "Timeout"
UNVIABLE = "Unviable"
REGEX_SPECIAL = re.compile(r"[\\.+*?()|\[\]{}^$]")
KERNELS = "kernels"
PROOF_MARKER = "kani::proof"


@dataclass(frozen=True)
class Survivor:
    path: str
    line: int
    description: str


class Rank(IntEnum):
    GUARDED_CHANGE = 0
    CHANGE = 1
    WORKSPACE = 2


@dataclass(frozen=True)
class Candidate:
    """A mutant as `cargo mutants --list` names it. The key changes when its file changes."""

    name: str
    package: str
    file: str
    line: int
    key: str
    rank: Rank


@dataclass
class Progress:
    tested: set[str] = field(default_factory=set)
    empty_runs: int = 0


def budget_seconds(settings: dict) -> dict[str, int]:
    configured = settings.get("quality", {}).get(BUDGET_KEY, {})
    if not isinstance(configured, dict) or set(configured) - set(DEFAULT_BUDGET_SECONDS):
        raise SystemExit(
            f"mutants: quality.{BUDGET_KEY} takes only {', '.join(DEFAULT_BUDGET_SECONDS)}"
        )
    for name, seconds in configured.items():
        if isinstance(seconds, bool) or not isinstance(seconds, int) or seconds < 1:
            raise SystemExit(f"mutants: quality.{BUDGET_KEY}.{name} must be a positive integer")
    return {**DEFAULT_BUDGET_SECONDS, **configured}


def full_timing(timing: dict) -> dict:
    return {} if timing.get("scope") == PARTIAL else timing


def estimate_seconds(mutants: int, timing: dict) -> float | None:
    per_mutant = timing.get("seconds_per_mutant")
    return None if per_mutant is None else mutants * per_mutant


def deferral(mutants: int, seconds: float, budget: float) -> str | None:
    """Why the diff run waits for the nightly run, or None when it fits the budget."""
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


def survivors(outcomes: dict, summary: str = SURVIVED) -> list[Survivor]:
    found = []
    for outcome in outcomes.get("outcomes", []):
        scenario = outcome.get("scenario")
        if not isinstance(scenario, dict) or outcome.get("summary") != summary:
            continue
        mutant = scenario.get("Mutant", {})
        path = PurePosixPath(WORKSPACE, mutant.get("file", "")).as_posix()
        line = mutant.get("span", {}).get("start", {}).get("line", 0)
        found.append(Survivor(path, line, mutant.get("name", "")))
    return found


def blocks(survivor: Survivor, root: Path) -> bool:
    return guarded(survivor.path, root)


def guarded(path: str, root: Path) -> bool:
    if KERNELS in PurePosixPath(path).parts[:-1]:
        return True
    source = root / path
    return source.is_file() and PROOF_MARKER in source.read_text(encoding="utf-8")


def report(outcomes: dict, root: Path) -> int:
    found = survivors(outcomes)
    timeouts = survivors(outcomes, TIMED_OUT)
    blocking = [survivor for survivor in found if blocks(survivor, root)]
    for survivor in found:
        label = "BLOCKS" if survivor in blocking else "survived"
        print(f"{label} {survivor.path}:{survivor.line}: {survivor.description}")
    for timeout in timeouts:
        print(f"timeout {timeout.path}:{timeout.line}: {timeout.description}")
    print(
        f"mutants: {len(found)} survived, {len(blocking)} in kernel or proof files, "
        f"{len(timeouts)} timed out"
    )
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


def store_timing(state: Path, measured: tuple[float, int], scope: str | None = None) -> None:
    state.mkdir(parents=True, exist_ok=True)
    entry = {
        "seconds_per_mutant": measured[0],
        "mutants": measured[1],
        "recorded_at": datetime.now(UTC).isoformat(timespec="seconds"),
    }
    if scope:
        entry["scope"] = scope
    (state / TIMING).write_text(json.dumps(entry, indent=2, sort_keys=True) + "\n")


def baseline_test_seconds(outcomes: dict) -> float | None:
    """How long the unmutated tests took, or None when they did not run or did not pass."""
    for outcome in outcomes.get("outcomes", []):
        if outcome.get("scenario") != "Baseline" or outcome.get("summary") != "Success":
            continue
        for phase in outcome.get("phase_results", []):
            if phase.get("phase") == "Test":
                return phase.get("duration")
    return None


def store_baseline(state: Path, outcomes: dict) -> bool:
    """Keep the time of the unmutated tests; False when the outcomes hold none."""
    seconds = baseline_test_seconds(outcomes)
    if seconds is None:
        return False
    entry = {
        "test_seconds": seconds,
        "recorded_at": datetime.now(UTC).isoformat(timespec="seconds"),
    }
    (state / BASELINE).write_text(json.dumps(entry, indent=2, sort_keys=True) + "\n")
    return True


def store_unfinished_baseline(state: Path, budget: float) -> None:
    """Keep the budget within which the unmutated tests did not finish."""
    entry = {
        "unfinished_within_seconds": budget,
        "recorded_at": datetime.now(UTC).isoformat(timespec="seconds"),
    }
    (state / BASELINE).write_text(json.dumps(entry, indent=2, sort_keys=True) + "\n")


def unmutated_tests_cut(output: Path) -> bool:
    """Whether cargo-mutants stopped after building the unmutated tree and before its tests ended.

    cargo-mutants 27.1.0 logs each command of the unmutated run in log/baseline.log, with a
    `*** result:` line after each one that ended, and writes no outcome for an interrupted run.
    """
    log = output / "mutants.out" / "log" / "baseline.log"
    if not log.is_file():
        return False
    results = [line for line in log.read_text().splitlines() if line.startswith("*** result:")]
    return results == ["*** result: Success"]


def unmutated_tests_over(state: Path, first_run: float) -> str | None:
    """Why no budgeted run can test a mutant, or None while one can."""
    path = state / BASELINE
    if not path.is_file():
        return None
    stored = json.loads(path.read_text())
    seconds = stored.get("test_seconds")
    if seconds is not None and seconds >= first_run:
        return f"the unmutated tests take {seconds:.0f} s, more than the first_run budget"
    bound = stored.get("unfinished_within_seconds")
    if bound is None or bound < first_run:
        return None
    return f"the unmutated tests did not finish within {bound:.0f} s, the first_run budget"


def skip_baseline(state: Path, root: Path) -> list[str]:
    """Arguments that reuse the stored time of the unmutated tests; none before it was stored."""
    path = state / BASELINE
    if not path.is_file():
        return []
    seconds = json.loads(path.read_text()).get("test_seconds")
    if seconds is None:
        return []
    settings = root / MUTANTS_SETTINGS
    configured = tomllib.loads(settings.read_text()) if settings.is_file() else {}
    multiplier = configured.get("timeout_multiplier", DEFAULT_TIMEOUT_MULTIPLIER)
    timeout = max(MINIMUM_TEST_TIMEOUT_SECONDS, math.ceil(seconds * multiplier))
    return ["--baseline=skip", "--timeout", str(timeout)]


def load_progress(state: Path) -> Progress:
    path = state / PROGRESS
    if not path.is_file():
        return Progress()
    stored = json.loads(path.read_text())
    return Progress(set(stored["tested"]), stored["empty_runs"])


def store_progress(state: Path, progress: Progress) -> None:
    entry = {"tested": sorted(progress.tested), "empty_runs": progress.empty_runs}
    staged = state / f"{PROGRESS}.tmp"
    staged.write_text(json.dumps(entry, indent=2) + "\n")
    staged.replace(state / PROGRESS)


def copy_repository(tree: Path) -> None:
    """Make `tree` hold the tracked and unignored files, writing only what changed."""
    listed = git("ls-files", "-z", "--cached", "--others", "--exclude-standard").split("\0")
    wanted = {name for name in listed if name and (ROOT / name).is_file()}
    if tree.is_dir():
        for path in copied_entries(tree):
            if path.relative_to(tree).as_posix() not in wanted:
                path.unlink()
    for name in wanted:
        source, target = ROOT / name, tree / name
        content = source.read_bytes()
        if not target.is_file() or target.read_bytes() != content:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(content)
        shutil.copymode(source, target)
    link_node_modules(tree, wanted)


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


def wait_until(process: subprocess.Popen, deadline: float | None) -> int | None:
    """The exit status, or None after stopping the process at the deadline.

    SIGINT makes cargo-mutants stop its build or test and keep the outcomes it has written.
    """
    timeout = None if deadline is None else max(0.0, deadline - time.monotonic())
    try:
        return process.wait(timeout)
    except BaseException as error:
        process.send_signal(signal.SIGINT)
        try:
            process.wait(STOP_GRACE_SECONDS)
        except subprocess.TimeoutExpired:
            process.kill()
        if isinstance(error, subprocess.TimeoutExpired):
            return None
        raise


@dataclass
class SharedServers:
    """The servers every test run of this script shares, started with the first one."""

    postgres: SharedPostgres | None
    fixtures: list[SharedFixture]
    started: float = field(default_factory=time.time)

    def environment(self, deadline: float | None) -> dict[str, str] | None:
        """The variables that point the tests at the servers, or None when one is not ready."""
        variables = {}
        if self.postgres is not None:
            address = self.postgres.url(deadline)
            if address is None:
                print(
                    "mutants: the shared PostgreSQL server was not ready in time", file=sys.stderr
                )
                return None
            variables[URL_VARIABLE] = address
        for fixture in self.fixtures:
            found = fixture.environment(deadline)
            if found is None:
                print(f"mutants: the shared {fixture.name} was not ready in time", file=sys.stderr)
                return None
            variables |= found
        return variables


@contextlib.contextmanager
def shared_servers() -> Iterator[SharedServers]:
    settings_path = ROOT / SETTINGS
    settings = tomllib.loads(settings_path.read_text()) if settings_path.is_file() else {}
    holders = settings.get("quality", {}).get(FIXTURES_KEY, {})
    with contextlib.ExitStack() as stack:
        postgres = None
        if (ROOT / GATE).is_file():
            postgres = SharedPostgres(["sh", str(GATE), "--test-postgres"], ROOT)
            stack.enter_context(postgres)
        fixtures = [
            stack.enter_context(SharedFixture(command, ROOT, name))
            for name, command in sorted(holders.items())
        ]
        yield SharedServers(postgres, fixtures)


def cargo_wrapper(state: Path) -> Path:
    """An executable for CARGO, which cargo-mutants runs as it is, without an interpreter."""
    wrapper = state / "cargo"
    command = shlex.join([sys.executable, str(ROOT / CARGO_WRAPPER)])
    wrapper.write_text(f'#!/bin/sh\nexec {command} "$@"\n')
    wrapper.chmod(0o755)
    return wrapper


def cargo_mutants(
    servers: SharedServers,
    state: Path,
    output: Path,
    extra: list[str],
    deadline: float | None = None,
) -> int | None:
    tree = state / "tree"
    copy_repository(tree)
    shutil.rmtree(output, ignore_errors=True)
    cargo = shutil.which("cargo")
    if cargo is None:
        raise SystemExit("mutants: cargo is not on PATH")
    command = ["cargo-mutants", "mutants", "--in-place", "--output", str(output), *extra]
    environment = {
        **environment_without_counts(),
        "CARGO": str(cargo_wrapper(state)),
        CARGO_VARIABLE: cargo,
        TREE_VARIABLE: str(tree),
        STARTED_VARIABLE: str(servers.started),
        "CARGO_TARGET_DIR": str(state / "target"),
    }
    shared = servers.environment(deadline)
    if shared is None:
        return None
    environment |= shared
    try:
        with start_process(command, cwd=tree / WORKSPACE, env=environment) as process:
            status = wait_until(process, deadline)
    finally:
        remove_leftover_containers(tree, servers.started)
    if status is not None and status not in CARGO_FINISHED:
        print(f"mutants: cargo mutants exited {status}", file=sys.stderr)
    return status


def read_outcomes(output: Path) -> dict:
    path = output / "mutants.out" / "outcomes.json"
    return json.loads(path.read_text()) if path.is_file() else {}


def require_cargo_mutants() -> None:
    if shutil.which("cargo-mutants") is None:
        found = None
    else:
        found = run_process(["cargo-mutants", "mutants", "--version"], capture_output=True)
    if found is None or found.returncode != 0:
        raise SystemExit(
            f"mutants: install it with `cargo install --locked cargo-mutants@{CARGO_MUTANTS}`"
        )


def listed_mutants(*arguments: str) -> list[dict]:
    command = ["cargo-mutants", "mutants", "--list", "--json", *arguments]
    result = run_process(command, cwd=ROOT / WORKSPACE, capture_output=True, text=True, check=True)
    return json.loads(result.stdout) if result.stdout.strip() else []


def candidates(changed: list[dict], everything: list[dict], root: Path) -> list[Candidate]:
    """Every mutant once: guarded changed lines, other changed lines, then the workspace."""
    in_diff = {mutant["name"] for mutant in changed}
    files = {mutant["file"] for mutant in everything}
    digests = {
        name: hashlib.sha256((root / WORKSPACE / name).read_bytes()).hexdigest() for name in files
    }
    guards = {name: guarded(f"{WORKSPACE}/{name}", root) for name in files}
    found = []
    for mutant in everything:
        rank = Rank.WORKSPACE
        if mutant["name"] in in_diff:
            rank = Rank.GUARDED_CHANGE if guards[mutant["file"]] else Rank.CHANGE
        key = f"{digests[mutant['file']]} {mutant['name']}"
        line = mutant["span"]["start"]["line"]
        found.append(Candidate(mutant["name"], mutant["package"], mutant["file"], line, key, rank))
    return sorted(found, key=lambda candidate: candidate.rank)


def next_batch(pending: list[Candidate]) -> list[Candidate]:
    """The leading mutants of one rank and package, so that the order between ranks holds."""
    first = pending[0]
    batch = []
    for candidate in pending[:BATCH_MUTANTS]:
        if (candidate.rank, candidate.package) != (first.rank, first.package):
            break
        batch.append(candidate)
    return batch


def name_pattern(name: str) -> str:
    return f"^{REGEX_SPECIAL.sub(lambda match: chr(92) + match[0], name)}$"


def selection_patch(batch: list[Candidate], workspace: Path) -> str:
    """A diff that adds the first line of each mutant, for `--in-diff`.

    cargo-mutants 27.1.0 applies no name filter to its "delete field" mutants, and `--file` would
    build and test every such mutant of the file. `--in-diff` selects them by line.
    """
    lines = defaultdict(set)
    for candidate in batch:
        lines[candidate.file].add(candidate.line)
    patch = []
    for name in sorted(lines):
        source = (workspace / name).read_text(encoding="utf-8").splitlines()
        patch += [f"--- a/{name}", f"+++ b/{name}"]
        for added, line in enumerate(sorted(lines[name])):
            patch += [f"@@ -{line - 1 - added},0 +{line},1 @@", f"+{source[line - 1]}"]
    return "\n".join(patch) + "\n"


def finished_mutants(outcomes: dict) -> tuple[set[str], int]:
    """The names with an outcome, and how many of them built and were tested."""
    names, tested = set(), 0
    for outcome in outcomes.get("outcomes", []):
        if not isinstance(outcome.get("scenario"), dict):
            continue
        tested += outcome.get("summary") != UNVIABLE
        names.add(outcome["scenario"]["Mutant"]["name"])
    return names, tested


@dataclass
class BudgetedRun:
    """Tests pending mutants batch by batch until a deadline."""

    servers: SharedServers
    state: Path
    budget: float
    deadline: float
    progress: Progress
    pending: list[Candidate]
    outcomes: list[dict] = field(default_factory=list)
    tested: int = 0
    built: bool = False
    measured: bool = False
    failed: bool = False
    cut_in_baseline: bool = False

    def run(self) -> None:
        output = self.state / "budget"
        while self.pending and not self.failed and time.monotonic() < self.deadline:
            batch = next_batch(self.pending)
            patterns = [part for item in batch for part in ("--re", name_pattern(item.name))]
            patch = self.state / "batch.diff"
            patch.write_text(selection_patch(batch, ROOT / WORKSPACE))
            selection = ["--in-diff", str(patch), *patterns]
            status: int | None = None
            try:
                baseline = skip_baseline(self.state, ROOT)
                status = cargo_mutants(
                    self.servers, self.state, output, [*baseline, *selection], self.deadline
                )
            finally:
                recorded = self.record(read_outcomes(output))
            stopped_unmeasured = status is None and not baseline and not self.measured
            if stopped_unmeasured and unmutated_tests_cut(output):
                store_unfinished_baseline(self.state, self.budget)
                self.cut_in_baseline = True
            self.failed = status is not None and (status not in CARGO_FINISHED or not recorded)

    def record(self, outcomes: dict) -> bool:
        """Keep a batch's results; False when it finished no mutant.

        A survivor that fails the run is not recorded as tested, so the next run tests it again.
        """
        found = outcomes.get("outcomes", [])
        self.measured |= store_baseline(self.state, outcomes)
        self.built |= any(outcome.get("summary") == "Success" for outcome in found)
        names, tested = finished_mutants(outcomes)
        retest = {
            survivor.description for survivor in survivors(outcomes) if blocks(survivor, ROOT)
        }
        self.outcomes += found
        self.tested += tested
        self.progress.tested |= {
            item.key for item in self.pending if item.name in names and item.name not in retest
        }
        self.pending = [item for item in self.pending if item.name not in names]
        if self.tested:
            self.progress.empty_runs = 0
            store_timing(self.state, seconds_per_mutant({"outcomes": self.outcomes}), PARTIAL)
        store_progress(self.state, self.progress)
        return any(isinstance(outcome.get("scenario"), dict) for outcome in found)


def cold(state: Path) -> bool:
    """Whether the run starts with a build that the budget of later runs does not allow for."""
    built = load_timing(state) and (state / "target").is_dir()
    return not built or load_progress(state).empty_runs > 0


def keep_out_of_the_result_cache() -> None:
    if log_directory := os.environ.get("BAUKIT_GATE_LOG_DIR"):
        Path(log_directory, f"{STEP}{NO_STORE_SUFFIX}").touch()


def report_empty_run(run: BudgetedRun, seconds: float, first_run: float) -> int:
    keep_out_of_the_result_cache()
    if run.cut_in_baseline and run.budget >= first_run:
        print(
            f"mutants: 0 mutants tested; the unmutated tests did not finish within "
            f"{run.budget:.0f} s, so later runs defer to the nightly run. Raise first_run in "
            f"[quality.{BUDGET_KEY}] of {SETTINGS} to test mutants in this step"
        )
        note("empty the unmutated tests take longer than the budget of this step")
        return 0
    if run.measured:
        print(
            f"mutants: 0 mutants tested in {seconds:.0f} s; the unmutated tests passed and the "
            "next runs skip them"
        )
        note("empty the budget ended after the unmutated tests")
        return 0
    run.progress.empty_runs += 1
    store_progress(run.state, run.progress)
    unfinished = "first mutant" if run.built else "build"
    print(f"mutants: 0 mutants tested, {unfinished} not finished after {seconds:.0f} s")
    note("empty the budget ended before the first mutant")
    return 0


def budgeted_diff(
    state: Path, changed: list[dict], budgets: tuple[float, float], started: float
) -> int:
    """Test mutants for the first of `budgets` (this run's, first_run) seconds."""
    budget, first_run = budgets
    order = candidates(changed, listed_mutants(), ROOT)
    if not order:
        print("mutants: the workspace has no mutants")
        note("checked 0 mutants")
        return 0
    progress = load_progress(state)
    progress.tested &= {candidate.key for candidate in order}
    pending = [candidate for candidate in order if candidate.key not in progress.tested]
    if not pending:
        progress.tested.clear()
        pending = order
    print(f"mutants: no timing from a full run yet; testing for up to {budget:.0f} s")
    with shared_servers() as servers:
        run = BudgetedRun(servers, state, budget, started + budget, progress, pending)
        run.run()
    seconds = time.monotonic() - started
    if run.failed:
        report({"outcomes": run.outcomes}, ROOT)
        return 1
    if run.tested == 0 and run.pending:
        return report_empty_run(run, seconds, first_run)
    status = report({"outcomes": run.outcomes}, ROOT)
    left = sum(candidate.rank < Rank.WORKSPACE for candidate in run.pending)
    print(
        f"mutants: tested {run.tested} in {seconds:.0f} s; {len(run.pending)} left, {left} of them "
        "in changed lines. Test every changed line by hand: make mutants-diff"
    )
    note(f"checked {run.tested} mutants")
    note(f"skipped {len(run.pending)} mutants left for the next run")
    return status


def diff(arguments: argparse.Namespace) -> int:
    started = time.monotonic()
    base = merge_base(arguments.base)
    state = ROOT / STATE
    state.mkdir(parents=True, exist_ok=True)
    patch = state / "branch.diff"
    patch.write_text(git("diff", f"--relative={WORKSPACE}", base, "--", WORKSPACE))
    changed = listed_mutants("--in-diff", str(patch))
    mutants = len(changed)
    print(f"mutants: {mutants} in the diff since {base[:12]}")
    seconds = estimate_seconds(mutants, full_timing(load_timing(state)))
    if not arguments.no_budget:
        budgets = budget_seconds(tomllib.loads((ROOT / SETTINGS).read_text()))
        later = arguments.budget or budgets["later"]
        if seconds is None:
            first = arguments.budget or budgets["first_run"]
            if reason := unmutated_tests_over(state, first):
                print(f"mutants: {reason}; deferred to nightly. Run it by hand: make mutants-diff")
                note(f"skipped {mutants} mutants that the nightly run tests")
                note("empty the unmutated tests take longer than the budget of this step")
                return 0
            budget = first if cold(state) else later
            return budgeted_diff(state, changed, (budget, first), started)
        if reason := deferral(mutants, seconds, later):
            print(f"mutants: {reason}; deferred to nightly. Run it by hand: make mutants-diff")
            note(f"skipped {mutants} mutants that the nightly run tests")
            note("empty the mutants take longer than the budget of this step")
            return 0
    if mutants == 0:
        note("empty the branch changes no line that has mutants")
        return 0
    with shared_servers() as servers:
        status = cargo_mutants(servers, state, state / "diff", ["--in-diff", str(patch)])
    store_baseline(state, read_outcomes(state / "diff"))
    print(f"mutants: ran in {time.monotonic() - started:.0f} s")
    if status not in CARGO_FINISHED:
        return 1
    note(f"checked {mutants} mutants")
    return report(read_outcomes(state / "diff"), ROOT)


def full(arguments: argparse.Namespace) -> int:
    state = ROOT / STATE
    extra = ["--shard", arguments.shard] if arguments.shard else []
    with shared_servers() as servers:
        status = cargo_mutants(servers, state, state / "full", extra)
    outcomes = read_outcomes(state / "full")
    store_baseline(state, outcomes)
    if measured := seconds_per_mutant(outcomes):
        store_timing(state, measured)
    if status not in CARGO_FINISHED:
        return 1
    note(f"checked {len(finished_mutants(outcomes)[0])} mutants")
    return report(outcomes, ROOT)


def raise_interrupt(_signum: int, _frame: object) -> None:
    raise KeyboardInterrupt


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    changed = commands.add_parser("diff", help="mutate the lines changed since BASE")
    changed.add_argument("--base", help="defaults to the merge base with origin/main")
    changed.add_argument("--budget", type=float, help=f"seconds; default [quality.{BUDGET_KEY}]")
    changed.add_argument("--no-budget", action="store_true", help="run whatever the estimate")
    changed.set_defaults(handler=diff)
    everything = commands.add_parser("full", help="mutate the whole workspace")
    everything.add_argument("--shard", help="K/N, one of N shards counted from 0")
    everything.set_defaults(handler=full)
    arguments = parser.parse_args(argv)
    require_cargo_mutants()
    signal.signal(signal.SIGTERM, raise_interrupt)
    try:
        return arguments.handler(arguments)
    except KeyboardInterrupt:
        print("mutants: interrupted; the results so far are kept", file=sys.stderr)
        return INTERRUPTED_EXIT


if __name__ == "__main__":
    sys.stdout.reconfigure(line_buffering=True)
    sys.exit(main())
