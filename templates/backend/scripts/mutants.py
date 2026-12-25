#!/usr/bin/env python3
"""Run cargo-mutants on the backend workspace.

`diff` mutates the lines changed since BASE (default: the merge base with origin/main). Once a
`full` run has stored its per-mutant time in .mutants/timing.json, an estimate over the budget runs
nothing and prints "deferred to nightly" with `make mutants-diff`, which runs it by hand without a
budget.

Without the timing of a `full` run, `diff` tests mutants until the budget is used up, stores the
timing it measured and prints how many are left. Changed lines whose survivors
fail the run go first, then the other changed lines, then the files that `mutants_first` under
`[quality]` in baukit.toml lists, in its order, then the rest of the workspace.
.mutants/progress.json records the tested mutants, so the next run continues with the others. The
budgets come from `[quality.mutants_budget_seconds]` in baukit.toml: `first_run` until one mutant
was tested, `later` after that. A run that tested none when `later` is over goes on up to
`first_run`. Before the budget starts, the run builds the unmutated tests for up to `build` seconds.
The next run goes on with a build that took longer. The command `build` finishes it without a limit.

A run that tests no mutant is no pass. It tells the gate why with an `untested` count and exit 0.
The second run in a row fails when the build finished no crate in its time, or when it was done and
no mutant got a verdict. A mutant that does not compile is no verdict. A caught mutant whose failed
tests had no time to run without it is not such a run: the next run with the same files starts with
that check. The third run without the time for it fails.

`diff` builds in a folder that all checkouts of the product on this host share, see
scripts/mutants_build.py. While another run uses it, or without room on the disk, a budgeted `diff`
tests nothing. BAUKIT_MUTANTS_TARGET_DIR and BAUKIT_MUTANTS_USE_WORKSPACE_TARGET choose another
build directory for one checkout. `full` builds in .mutants.

cargo-mutants runs the unmutated tests before it tests mutants, to check they pass and to set the
timeout. A budgeted `diff` skips them: the gate's test step already ran them, and on a cold build
they would use up the budget. It passes the timeout cargo-mutants would set from the time
baseline.json beside the build stores, that time times `timeout_multiplier` of
backend/.cargo/mutants.toml, at least 20 seconds. The timeout is at most half of `first_run`, and
half of `first_run` without a stored time, so a mutant whose tests hang ends as a timeout before
the budget does and the next run goes on with the others.

`diff --baseline` runs the unmutated tests with its first mutants, unless baseline.json
says that they passed on the same inputs. A weekly run that calls the script many times passes it
each time and tests the unmutated code once.

`full` and `make mutants-diff` always run the unmutated tests and store their time, so the nightly
run fails when they do not pass. A mutant that no test catches runs the whole suite. When the
stored time is at least `first_run`, no run of the step can test such a mutant, and the step prints
"deferred to nightly" until `first_run` is raised above it.

`full` mutates the whole workspace, or one shard of it, and refreshes the timing file.

A verdict counts only for the inputs it was found with: every tracked or unignored file of the
repository, and the versions of cargo-mutants, nextest and rustc. Any change to them makes the
mutant pending again. Mutants outside the changed lines then wait behind those that were not tested
since their file changed, so runs with commits in between still get through the workspace.

A run that is killed keeps what its batch found. cargo-mutants writes each result at once, and the
next budgeted `diff` reads them. It keeps the survivors, the timeouts and the mutants proven not to
build, and goes on with the next mutant. The failed tests of a caught mutant can no longer run
against the servers it used, so it gets no verdict and waits behind the untested mutants. An
interrupted run does the same before it ends.

.mutants/survivors.json lists the survivors of all runs. A survivor leaves it when a later run gives
the same change of the same file another result, or when a budgeted `diff` finds that the workspace
no longer has that mutant.

A survivor is a mutant no test caught. It fails the run when its file lies under a `kernels/`
directory or holds a Kani proof. Every other survivor is listed, and so is every timeout, which
fails nothing.

The backend reads files outside its workspace, such as `limits.json` at the repository root, and
cargo-mutants copies only the workspace. So each run copies the repository's tracked and
unignored files into the folder of the build and mutates that copy in place, with a build directory
that later runs reuse. Only changed files are copied again, because an old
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
them by the `dev.baukit.test.manifest-dir` label that baukit-test puts on its containers. It also
drops the databases they left on the shared PostgreSQL server.

A failing test catches a mutant only when it passes without the mutant. After each cargo-mutants
call the tests that failed run on the unmutated code, against the servers the mutants used, for at
most half of `first_run` past the budget: at least five times alone, once next to the other tests,
and more often while that is cheap. A mutant that no other test caught gets no verdict, and the run
fails.

A mutant that does not build counts as done only when the unmutated code builds. A later mutant of
the same call that built shows it. For those after the last one that built, the script builds the
unmutated code once. A build or test run that ends with an exit code that says nothing about the
mutant gives no verdict and fails the run. A run in which the unmutated code fails leaves
baseline.json as it was and records no mutant that needs that code to work.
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
from collections.abc import Callable, Collection, Container, Iterable, Iterator
from dataclasses import asdict, dataclass, field
from datetime import UTC, datetime
from enum import IntEnum
from pathlib import Path, PurePosixPath

from caught_mutants import (
    INSTA_ENVIRONMENT,
    REPORT_ENVIRONMENT,
    UNMUTATED_LOG,
    Test,
    confirm_caught,
    drop_unproven,
    have_results,
    unproven_builds,
    without_verdict,
)
from mutants_build import (
    TARGET,
    Build,
    DiskShort,
    capped_lints,
    compiler_environment,
    compiler_identity,
    drop_stale_entries,
    finished_units,
    link_node_modules,
    shared_build,
)
from mutants_cargo import (
    CARGO_VARIABLE,
    OUTCOMES_VARIABLE,
    POSTGRES_VARIABLE,
    STARTED_VARIABLE,
    TREE_VARIABLE,
    saved_outcomes,
)
from mutants_progress import (
    SURVIVORS,
    Batch,
    InUse,
    Progress,
    forget_removed_survivors,
    load_progress,
    load_survivors,
    mutant_key,
    only_run,
    read_json,
    recorded_process,
    store_progress,
    update_survivors,
    write_json,
)
from process_runner import run_process, running_process, wait_for_end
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
TIMING = "timing.json"
BASELINE = "baseline.json"
MUTANTS_SETTINGS = Path(WORKSPACE, ".cargo", "mutants.toml")
# cargo-mutants 27.1.0 defaults for the timeout it sets from the unmutated tests.
DEFAULT_TIMEOUT_MULTIPLIER = 5.0
MINIMUM_TEST_TIMEOUT_SECONDS = 20
RUNS_WITHOUT_A_MUTANT = 2
RUNS_WITHOUT_A_CONFIRMATION = 3
# The output of cargo-mutants with the caught mutants that the next run confirms, and their batch.
UNCONFIRMED = "unconfirmed"
UNCONFIRMED_BATCH = "batch.json"
UNCONFIRMED_OUTCOMES = "unconfirmed.json"
UNPROVEN_BUILDS = "unproven-builds.json"
SETTINGS = "baukit.toml"
BRANCH_PATCH = "branch.diff"
BUILD_LOG = "build.log"
BUDGET_KEY = "mutants_budget_seconds"
FIXTURES_KEY = "mutants_fixtures"
FIRST_KEY = "mutants_first"
CARGO_WRAPPER = Path("scripts", "mutants_cargo.py")
DEFAULT_BUDGET_SECONDS = {"build": 900, "first_run": 300, "later": 60}
PARTIAL = "partial"
# One cargo-mutants call tests at most this many mutants.
BATCH_MUTANTS = 200
STOP_GRACE_SECONDS = 10
RESULT_POLL_SECONDS = 1
SHOWN_LOG_LINES = 30
# What the messages about runs without a result suggest for a mutant that takes long.
LONG_BUDGET_SECONDS = 1800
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
TARGET_DIR_VARIABLE = "BAUKIT_MUTANTS_TARGET_DIR"
WORKSPACE_TARGET_VARIABLE = "BAUKIT_MUTANTS_USE_WORKSPACE_TARGET"
# cargo-mutants skips #[cfg(test)], not #[cfg(kani)]; proof-mutants tests Kani proofs.
KANI_PROOFS_EXCLUDE = ("--exclude-re", r"\bproofs::")
COMPILER_COMMAND = ("rustc", "-vV")
VERSION_COMMANDS = (
    ("cargo-mutants", "mutants", "--version"),
    ("cargo", "nextest", "--version"),
    COMPILER_COMMAND,
)
STAMP_FILE = ".stamp"


@dataclass(frozen=True)
class Survivor:
    path: str
    line: int
    description: str


class Rank(IntEnum):
    GUARDED_CHANGE = 0
    CHANGE = 1
    LISTED = 2
    WORKSPACE = 3


@dataclass(frozen=True)
class Candidate:
    """A mutant as `cargo mutants --list` names it. The key changes when its file changes."""

    name: str
    package: str
    file: str
    line: int
    digest: str
    rank: Rank

    @property
    def key(self) -> str:
        return mutant_key(self.digest, self.name)


@dataclass(frozen=True)
class Inputs:
    """What a verdict depends on: the tools, and every file the copy of the repository gets."""

    tools: str
    files: dict[str, str]
    digest: str

    @classmethod
    def read(cls, tools: str | None = None) -> Inputs:
        tools = tools or tool_versions()
        files = {
            name: hashlib.sha256((ROOT / name).read_bytes()).hexdigest()
            for name in repository_files()
        }
        return cls(tools, files, hashlib.sha256(json.dumps([tools, files]).encode()).hexdigest())

    def unchanged(self) -> bool:
        now = Inputs.read(self.tools)
        changed = sorted(name for name, _ in self.files.items() ^ now.files.items())
        if changed:
            print(
                f"mutants: {changed[0]} changed during the run, so its results are listed but do "
                "not count as verdicts"
            )
        return not changed


def version(command: tuple[str, ...]) -> str:
    return run_process(
        list(command), cwd=ROOT / WORKSPACE, capture_output=True, text=True, check=True
    ).stdout


def tool_versions() -> str:
    return "".join(map(version, VERSION_COMMANDS))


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


def first_files(settings: dict) -> list[str]:
    """The files whose mutants go before the rest of the workspace, relative to the workspace."""
    configured = settings.get("quality", {}).get(FIRST_KEY, [])
    if not isinstance(configured, list) or not all(isinstance(name, str) for name in configured):
        raise SystemExit(f"mutants: quality.{FIRST_KEY} must be an array of files")
    for name in configured:
        if PurePosixPath(name).parts[:1] != (WORKSPACE,) or not (ROOT / name).is_file():
            raise SystemExit(f"mutants: quality.{FIRST_KEY}: {name} is no file under {WORKSPACE}/")
    return [PurePosixPath(name).relative_to(WORKSPACE).as_posix() for name in configured]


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


def load_timing(folder: Path) -> dict:
    return read_json(folder / TIMING)


def store_timing(folder: Path, measured: tuple[float, int], scope: str | None = None) -> None:
    entry = {
        "seconds_per_mutant": measured[0],
        "mutants": measured[1],
        "recorded_at": datetime.now(UTC).isoformat(timespec="seconds"),
    }
    if scope:
        entry["scope"] = scope
    write_json(folder / TIMING, entry)


def baseline_test_seconds(outcomes: dict) -> float | None:
    """How long the unmutated tests took, or None when they did not run or did not pass."""
    for outcome in outcomes.get("outcomes", []):
        if outcome.get("scenario") != "Baseline" or outcome.get("summary") != "Success":
            continue
        for phase in outcome.get("phase_results", []):
            if phase.get("phase") == "Test":
                return phase.get("duration")
    return None


def store_baseline(folder: Path, outcomes: dict, inputs: str | None) -> bool:
    """Keep the time of the unmutated tests; False when the outcomes hold none."""
    seconds = baseline_test_seconds(outcomes)
    if seconds is None:
        return False
    entry = {
        "inputs": inputs,
        "test_seconds": seconds,
        "recorded_at": datetime.now(UTC).isoformat(timespec="seconds"),
    }
    write_json(folder / BASELINE, entry)
    return True


def load_baseline(build: Build) -> dict:
    """What the last run of the unmutated tests stored, first by a `diff`, then by a `full` run."""
    return read_json(build.folder / BASELINE) or read_json(ROOT / STATE / BASELINE)


def baseline_passed(build: Build, inputs: Inputs) -> bool:
    """Whether the unmutated tests passed on exactly these inputs."""
    return load_baseline(build).get("inputs") == inputs.digest


def unmutated_tests_over(build: Build, first_run: float) -> str | None:
    """Why no budgeted run can test a mutant, or None while one can."""
    seconds = load_baseline(build).get("test_seconds")
    if seconds is None or seconds < first_run:
        return None
    return f"the unmutated tests take {seconds:.0f} s, more than the first_run budget"


def longest_test_seconds(first_run: float) -> int:
    return max(MINIMUM_TEST_TIMEOUT_SECONDS, math.floor(first_run / 2))


def unmutated_grace_seconds(first_run: float) -> float:
    """How far the runs without a mutant may pass the budget.

    Half is for the tests, as long as a mutant's tests get, and half for the build before them.
    """
    return 2 * longest_test_seconds(first_run)


def cargo_mutants_settings() -> dict:
    path = ROOT / MUTANTS_SETTINGS
    return tomllib.loads(path.read_text()) if path.is_file() else {}


def skip_baseline(build: Build, first_run: float) -> list[str]:
    """Arguments that skip the unmutated tests, with a timeout that ends before `first_run`."""
    longest = longest_test_seconds(first_run)
    seconds = load_baseline(build).get("test_seconds")
    if seconds is None:
        return ["--baseline=skip", "--timeout", str(longest)]
    multiplier = cargo_mutants_settings().get("timeout_multiplier", DEFAULT_TIMEOUT_MULTIPLIER)
    timeout = max(MINIMUM_TEST_TIMEOUT_SECONDS, math.ceil(seconds * multiplier))
    return ["--baseline=skip", "--timeout", str(min(timeout, longest))]


def repository_files() -> list[str]:
    """The tracked and unignored files."""
    listed = git("ls-files", "-z", "--cached", "--others", "--exclude-standard").split("\0")
    return sorted({name for name in listed if name and (ROOT / name).is_file()})


def copy_repository(tree: Path) -> None:
    """Make `tree` hold the tracked and unignored files, writing only what changed."""
    wanted = set(repository_files())
    drop_stale_entries(ROOT, tree, wanted)
    for name in wanted:
        source, target = ROOT / name, tree / name
        content = source.read_bytes()
        if not target.is_file() or target.read_bytes() != content:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(content)
        shutil.copymode(source, target)
    link_node_modules(ROOT, tree, wanted)


def interrupt(process: subprocess.Popen) -> None:
    """Make cargo-mutants stop its build or test and keep the outcomes it has written."""
    process.send_signal(signal.SIGINT)
    if wait_for_end(process, time.monotonic() + STOP_GRACE_SECONDS) is None:
        process.kill()


def terminate_group(process: subprocess.Popen) -> None:
    """Stop a test run the way cargo-mutants does, which scripts/mutants_cargo.py relies on."""
    with contextlib.suppress(ProcessLookupError):
        os.killpg(process.pid, signal.SIGTERM)
        try:
            wait_for_end(process, time.monotonic() + STOP_GRACE_SECONDS)
        finally:
            os.killpg(process.pid, signal.SIGKILL)


def wait_until(
    process: subprocess.Popen,
    deadline: float | None,
    stop: Callable[[subprocess.Popen], None] = interrupt,
    done: Callable[[], bool] = lambda: False,
) -> int | None:
    """The exit status, or None after stopping the process at the deadline or once it is `done`."""
    ends = math.inf if deadline is None else deadline
    while True:
        status = wait_for_end(process, min(ends, time.monotonic() + RESULT_POLL_SECONDS))
        if status is not None:
            return status
        if time.monotonic() >= ends or done():
            stop(process)
            return None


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
            variables |= {URL_VARIABLE: address, POSTGRES_VARIABLE: address}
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


def cargo_wrapper(folder: Path) -> Path:
    """An executable for CARGO, which cargo-mutants runs as it is, without an interpreter."""
    wrapper = folder / "cargo"
    command = shlex.join([sys.executable, str(ROOT / CARGO_WRAPPER)])
    wrapper.write_text(f'#!/bin/sh\nexec {command} "$@"\n')
    wrapper.chmod(0o755)
    return wrapper


def chosen_target() -> Path | None:
    """The target directory that a gate host or CI sets for mutant builds."""
    override = os.environ.get(TARGET_DIR_VARIABLE, "").strip()
    if override:
        return Path(override).expanduser().resolve()
    if os.environ.get(WORKSPACE_TARGET_VARIABLE, "").strip() == "1":
        return ROOT / WORKSPACE / "target"
    return None


def compiler_choice() -> dict[str, str]:
    return compiler_environment(tomllib.loads((ROOT / SETTINGS).read_text()))


def compiler() -> str:
    return compiler_identity(version(COMPILER_COMMAND), compiler_choice())


def checkout_build() -> Build:
    """A build in the checkout, for the runs that mutate the whole workspace over many hours."""
    state = ROOT / STATE
    build = Build(state, chosen_target() or state / TARGET)
    build.drop_other_compiler(compiler())
    return build


@contextlib.contextmanager
def diff_build(settings: dict) -> Iterator[Build]:
    """The build that the checkouts of this product share, or the one a gate host or CI chose."""
    if chosen_target() is not None:
        yield checkout_build()
        return
    product = settings.get("app", {}).get("name")
    with shared_build(product, compiler()) as build:
        yield build


def has_target_artifacts(directory: Path) -> bool:
    return directory.is_dir() and any(entry.name != STAMP_FILE for entry in directory.iterdir())


@dataclass(frozen=True)
class Limits:
    """When the mutants stop, and when the tests of the unmutated code after them do.

    `first` is how long a run goes on past `mutants` while no mutant was tested.
    """

    mutants: float | None = None
    unmutated: float | None = None
    first: float | None = None

    def seconds_left(self) -> float:
        return math.inf if self.mutants is None else self.mutants - time.monotonic()


NO_LIMITS = Limits()


@dataclass(frozen=True)
class RunsWithoutMutant:
    """Runs Cargo commands on the unmutated copy with the build of the mutants."""

    build: Build
    environment: dict[str, str]
    log: Path
    ends: float | None

    def run(self, command: list[str], until: Collection[Test] = ()) -> tuple[int | None, str]:
        """Run `command`, and stop it once each test in `until` has a result."""
        copy_repository(self.build.tree)
        command = [self.environment.get("CARGO", command[0]), *command[1:]]
        with (
            self.log.open("w") as output,
            running_process(
                command,
                terminate_group,
                cwd=self.build.tree / WORKSPACE,
                env={
                    **self.environment,
                    **capped_lints(cargo_mutants_settings(), self.environment),
                    **INSTA_ENVIRONMENT,
                },
                stdout=output,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            ) as process,
            recorded_process(self.build.folder, process),
        ):
            status = wait_until(
                process, self.ends, terminate_group, lambda: have_results(self.log, set(until))
            )
        return status, self.log.read_text(errors="replace")


def cargo_environment(build: Build, started: float, outcomes: Path) -> dict[str, str]:
    """The same for every build in the target directory, or Cargo would build it again."""
    cargo = shutil.which("cargo")
    if cargo is None:
        raise SystemExit("mutants: cargo is not on PATH")
    return {
        **environment_without_counts(),
        **REPORT_ENVIRONMENT,
        **compiler_choice(),
        "CARGO": str(cargo_wrapper(build.folder)),
        CARGO_VARIABLE: cargo,
        TREE_VARIABLE: str(build.tree),
        STARTED_VARIABLE: str(started),
        OUTCOMES_VARIABLE: str(outcomes),
        "CARGO_TARGET_DIR": str(build.target),
    }


def build_tests(build: Build, ends: float | None = None) -> int | None:
    """Build the tests of the unmutated code. None when the time ended first.

    Cargo keeps every crate it finished, so the next call goes on from there.
    """
    log = ROOT / STATE / BUILD_LOG
    environment = cargo_environment(build, time.time(), log.with_name("no-outcomes.json"))
    arguments = cargo_mutants_settings().get("additional_cargo_args", [])
    command = [environment["CARGO"], "nextest", "run", "--no-run", *arguments]
    status, output = RunsWithoutMutant(build, environment, log, ends).run(command)
    if status:
        print("\n".join(output.splitlines()[-SHOWN_LOG_LINES:]), file=sys.stderr)
        print(
            f"mutants: the unmutated code does not build, exit {status}, so no mutant was tested; "
            f"the run fails. Log: {log}"
        )
    return status


def wait_for_mutants(process: subprocess.Popen, limits: Limits, output: Path) -> int | None:
    """Like `wait_until`, but goes on until the limit of the first mutant while none was tested."""
    status = wait_for_end(process, limits.mutants)
    first = limits.first or 0
    while status is None and time.monotonic() < first and not any_tested(output):
        status = wait_for_end(process, min(first, time.monotonic() + RESULT_POLL_SECONDS))
    if status is None:
        interrupt(process)
    return status


def any_tested(output: Path) -> bool:
    return finished_mutants(read_json(outcomes_path(output)))[1] > 0


def cargo_mutants(
    servers: SharedServers,
    build: Build,
    output: Path,
    extra: list[str],
    limits: Limits = NO_LIMITS,
) -> int | None:
    """Run cargo-mutants, then confirm what it caught. None when a time limit ended either."""
    tree = build.tree
    copy_repository(tree)
    outcomes = outcomes_path(output)
    shutil.rmtree(output, ignore_errors=True)
    command = [
        "cargo-mutants",
        "mutants",
        "--in-place",
        *KANI_PROOFS_EXCLUDE,
        "--output",
        str(output),
        *extra,
    ]
    environment = test_environment(servers, build, outcomes, limits)
    if environment is None:
        return None
    try:
        with (
            running_process(command, interrupt, cwd=tree / WORKSPACE, env=environment) as process,
            recorded_process(build.folder, process, output),
        ):
            status = wait_for_mutants(process, limits, output)
        if status is not None and status not in CARGO_FINISHED:
            print(f"mutants: cargo mutants exited {status}", file=sys.stderr)
        without_mutants = confirm(build, output, environment, limits)
    finally:
        remove_leftover_containers(tree, servers.started)
    return status if without_mutants == 0 else without_mutants


def test_environment(
    servers: SharedServers, build: Build, outcomes: Path, limits: Limits
) -> dict[str, str] | None:
    """The environment of a test run, or None when a server is not ready in time."""
    shared = servers.environment(limits.first or limits.mutants)
    return None if shared is None else cargo_environment(build, servers.started, outcomes) | shared


def confirm(build: Build, output: Path, environment: dict[str, str], limits: Limits) -> int | None:
    """Confirm the verdicts in `output`, and note there those that the time was too short for."""
    outcomes = outcomes_path(output)
    unproven, before = unproven_builds(outcomes), read_outcomes(output)
    status = confirm_caught(
        outcomes,
        RunsWithoutMutant(build, environment, output / UNMUTATED_LOG, limits.unmutated).run,
        limits.seconds_left,
    )
    kept = {mutant["name"] for mutant in mutants_in(read_outcomes(output))}
    if dropped := [name for name in unproven if name not in kept]:
        write_json(output / UNPROVEN_BUILDS, dropped)
    unconfirmed = without_verdict(outcomes, before)
    if status is None and unconfirmed["outcomes"]:
        write_json(output / UNCONFIRMED_OUTCOMES, unconfirmed)
    return status


def confirm_again(
    servers: SharedServers, build: Build, stored: Path, output: Path, limits: Limits
) -> int | None:
    """Confirm the caught mutants in `stored`, a copy of an earlier `output`."""
    shutil.rmtree(output, ignore_errors=True)
    environment = test_environment(servers, build, outcomes_path(output), limits)
    if environment is None:
        return None
    shutil.copytree(stored, output)
    try:
        return confirm(build, output, environment, limits)
    finally:
        remove_leftover_containers(build.tree, servers.started)


def outcomes_path(output: Path) -> Path:
    return output / "mutants.out" / "outcomes.json"


def read_outcomes(output: Path) -> dict:
    path = outcomes_path(output)
    return json.loads(path.read_text()) if path.is_file() else {}


def restore_outcomes(output: Path) -> None:
    """Take the last whole copy of an outcomes.json that a kill cut short."""
    path = outcomes_path(output)
    try:
        read_outcomes(output)
    except json.JSONDecodeError:
        saved = saved_outcomes(path)
        path.write_text(saved.read_text() if saved.is_file() else '{"outcomes": []}\n')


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
    command = ["cargo-mutants", "mutants", "--list", "--json", *KANI_PROOFS_EXCLUDE, *arguments]
    result = run_process(command, cwd=ROOT / WORKSPACE, capture_output=True, text=True, check=True)
    return json.loads(result.stdout) if result.stdout.strip() else []


def file_digests(listed: list[dict]) -> dict[str, str]:
    """The digest of each file with one of these mutants."""
    return {
        name: hashlib.sha256((ROOT / WORKSPACE / name).read_bytes()).hexdigest()
        for name in {mutant["file"] for mutant in listed}
    }


def candidates(changed: list[dict], everything: list[dict], first: list[str]) -> list[Candidate]:
    """Every mutant once: guarded changed lines, other changed lines, `first`, the workspace."""
    in_diff = {mutant["name"] for mutant in changed}
    digests = file_digests(everything)
    guards = {name: guarded(f"{WORKSPACE}/{name}", ROOT) for name in digests}
    places = {name: place for place, name in enumerate(first)}
    found = []
    for mutant in everything:
        file = mutant["file"]
        rank = Rank.LISTED if file in places else Rank.WORKSPACE
        if mutant["name"] in in_diff:
            rank = Rank.GUARDED_CHANGE if guards[file] else Rank.CHANGE
        line = mutant["span"]["start"]["line"]
        found.append(Candidate(mutant["name"], mutant["package"], file, line, digests[file], rank))

    def order(candidate: Candidate) -> tuple[Rank, int]:
        listed = candidate.rank is Rank.LISTED
        return candidate.rank, places[candidate.file] if listed else 0

    return sorted(found, key=order)


def pending_mutants(order: list[Candidate], progress: Progress, inputs: Inputs) -> list[Candidate]:
    """The mutants whose verdict does not count: changed lines first, then the others.

    Within both the untested mutants go before those tested on other inputs, the oldest first.
    """
    ages = {key: age for age, key in enumerate(progress.verdicts)}
    pending = [item for item in order if not progress.counts(item.key, inputs.digest)]

    def place(item: Candidate) -> tuple[bool, bool, Rank, int]:
        tested = item.key in ages
        return item.rank >= Rank.LISTED, tested, item.rank, ages.get(item.key, 0)

    return sorted(pending, key=place)


def next_batch(pending: list[Candidate], tested: Container[str]) -> list[Candidate]:
    """The leading mutants of one rank and package that all are in `tested` or all are not.

    cargo-mutants tests a batch in the order of the source files, so only the batches keep an order.
    """

    def group(item: Candidate) -> tuple[Rank, str, bool]:
        return item.rank, item.package, item.key in tested

    first = group(pending[0])
    batch = []
    for candidate in pending[:BATCH_MUTANTS]:
        if group(candidate) != first:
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


def mutants_in(outcomes: dict) -> list[dict]:
    scenarios = [outcome["scenario"] for outcome in outcomes.get("outcomes", [])]
    return [scenario["Mutant"] for scenario in scenarios if isinstance(scenario, dict)]


def record_survivors(state: Path, outcomes: dict, digests: dict[str, str]) -> None:
    """Bring .mutants/survivors.json up to date with the results of one cargo-mutants call."""
    tested = {mutant["name"]: {"file": mutant["file"]} for mutant in mutants_in(outcomes)}
    for survivor in survivors(outcomes):
        tested[survivor.description]["line"] = survivor.line
    if tested:
        update_survivors(state, tested, digests)


def report_survivors_file(state: Path) -> None:
    if stored := load_survivors(state):
        print(f"mutants: {STATE / SURVIVORS} lists {len(stored)} survivors of all runs")


@dataclass
class BudgetedRun:
    """Tests pending mutants batch by batch until a deadline."""

    servers: SharedServers
    state: Path
    build: Build
    first_run: float
    deadline: float
    first_deadline: float
    progress: Progress
    inputs: Inputs
    pending: list[Candidate] = field(default_factory=list)
    baseline: bool = False
    outcomes: dict[str, dict] = field(default_factory=dict)
    tested: int = 0
    settled: int = 0
    uncompiled: int = 0
    unconfirmed: int = 0
    failed: bool = False

    def results(self) -> dict:
        return {"outcomes": list(self.outcomes.values())}

    @property
    def output(self) -> Path:
        return self.state / "budget"

    def limits(self) -> Limits:
        """The run ends later while no mutant was tested, so a slow first one is not in vain."""
        first = None if self.tested else self.first_deadline
        grace = unmutated_grace_seconds(self.first_run)
        return Limits(self.deadline, max(self.deadline, first or 0) + grace, first)

    def in_time(self) -> bool:
        limits = self.limits()
        return time.monotonic() < max(limits.mutants, limits.first or 0)

    def run(self) -> None:
        output = self.output
        while self.pending and not self.failed and self.in_time():
            batch = next_batch(self.pending, self.progress.verdicts)
            patterns = [part for item in batch for part in ("--re", name_pattern(item.name))]
            patch = self.state / "batch.diff"
            patch.write_text(selection_patch(batch, ROOT / WORKSPACE))
            selection = ["--in-diff", str(patch), *patterns]
            shutil.rmtree(output, ignore_errors=True)
            files = {item.file: item.digest for item in batch}
            self.progress.batch = Batch(self.inputs.digest, files)
            store_progress(self.state, self.progress)
            baseline = [] if self.baseline else skip_baseline(self.build, self.first_run)
            try:
                status = cargo_mutants(
                    self.servers, self.build, output, [*baseline, *selection], self.limits()
                )
            except BaseException:
                self.recover()
                raise
            proven = status is None or status in CARGO_FINISHED
            unproven = self.unproven_builds(batch) if status is None else []
            settled = self.record(read_outcomes(output), unproven, keep_baseline=proven)
            if status is None:
                self.keep_unconfirmed(Batch(self.inputs.digest, files))
            self.failed = status is not None and (status not in CARGO_FINISHED or not settled)
            if status in CARGO_FINISHED and not settled:
                print(
                    f"mutants: cargo-mutants gave none of {len(batch)} mutants a result, the first "
                    f"is {batch[0].name}; the run fails. Log: {output / 'mutants.out/debug.log'}"
                )

    def confirm_earlier(self) -> None:
        """Start with the mutants that an earlier run caught and had no time to confirm."""
        stored = self.build.folder / UNCONFIRMED
        batch = read_json(stored / UNCONFIRMED_BATCH)
        if batch.get("inputs") != self.inputs.digest:
            return
        print("mutants: first confirming what an earlier run caught")
        self.progress.batch = Batch(**batch)
        self.unconfirmed = len(read_outcomes(stored)["outcomes"])
        status = confirm_again(self.servers, self.build, stored, self.output, self.limits())
        self.record(read_outcomes(self.output), keep_baseline=False)
        if status is None:
            self.keep_unconfirmed(Batch(**batch))
            return
        self.unconfirmed = 0
        self.failed = status != 0
        self.forget_unconfirmed()

    def forget_unconfirmed(self) -> None:
        stored = self.build.folder / UNCONFIRMED
        (stored / UNCONFIRMED_BATCH).unlink(missing_ok=True)
        shutil.rmtree(stored, ignore_errors=True)

    def keep_unconfirmed(self, batch: Batch) -> None:
        """Keep the caught mutants of the last output that still need a run without them.

        They lie beside the build, where another checkout with the same files finds them too. The
        batch comes last, so a copy that a kill cut short does not count.
        """
        left = self.output / UNCONFIRMED_OUTCOMES
        if not left.is_file():
            return
        left.replace(outcomes_path(self.output))
        self.unconfirmed = len(read_outcomes(self.output)["outcomes"])
        self.forget_unconfirmed()
        if not self.inputs.unchanged():
            return
        stored = self.build.folder / UNCONFIRMED
        shutil.copytree(self.output, stored)
        write_json(stored / UNCONFIRMED_BATCH, asdict(batch))
        print(f"mutants: {self.unconfirmed} caught, still to confirm; the next run starts there")

    def unproven_builds(self, batch: list[Candidate]) -> list[str]:
        """The keys of the mutants that did not compile before the time for their check ended."""
        path = self.output / UNPROVEN_BUILDS
        names = json.loads(path.read_text()) if path.is_file() else []
        self.uncompiled += len(names)
        return [item.key for item in batch if item.name in names]

    def recover(self) -> None:
        """Keep what the batch in the progress file found before its run was cut short."""
        batch = self.progress.batch
        if batch is None:
            return
        restore_outcomes(self.output)
        found = {
            mutant["name"]: mutant_key(batch.files[mutant["file"]], mutant["name"])
            for mutant in mutants_in(read_outcomes(self.output))
        }
        unproven = [found[name] for name in sorted(drop_unproven(outcomes_path(self.output)))]
        outcomes = read_outcomes(self.output)
        kept = self.record(outcomes, unproven, keep_baseline=True)
        print(
            f"mutants: kept the results of {kept} mutants of a run that was cut short; "
            f"{len(unproven)} more need another test run"
        )

    def record(self, outcomes: dict, unproven: Iterable[str] = (), *, keep_baseline: bool) -> int:
        """Keep a batch's results and return how many mutants have one.

        A survivor that fails the run is not recorded as tested, so the next run tests it again.
        Neither is a verdict that the run without the mutant refuted. The `unproven` mutants had no
        such run. Their keys go behind the untested ones.
        """
        batch, self.progress.batch = self.progress.batch, None
        current = batch.inputs == self.inputs.digest
        inputs = self.inputs.digest if current and self.inputs.unchanged() else None
        record_survivors(self.state, outcomes, batch.files)
        names, tested = finished_mutants(outcomes)
        retest = {
            survivor.description for survivor in survivors(outcomes) if blocks(survivor, ROOT)
        }
        digests = {found["name"]: batch.files[found["file"]] for found in mutants_in(outcomes)}
        for name in names:
            key = mutant_key(digests[name], name)
            if name in retest:
                self.progress.verdicts.pop(key, None)
            else:
                self.progress.settle(key, inputs)
        for key in unproven:
            self.progress.settle(key, None)
        if keep_baseline and store_baseline(self.build.folder, outcomes, inputs):
            self.baseline = False
        if names and current:
            self.outcomes |= {
                outcome["scenario"]["Mutant"]["name"]: outcome
                for outcome in outcomes["outcomes"]
                if isinstance(outcome.get("scenario"), dict)
            }
            self.tested += tested
            self.settled += len(names)
            self.uncompiled += len(names) - tested
            if self.tested:
                self.build.forget_empty_runs()
                store_timing(self.build.folder, seconds_per_mutant(self.results()), PARTIAL)
        self.pending = [item for item in self.pending if item.name not in names]
        store_progress(self.state, self.progress)
        return len(names)


def cold(build: Build) -> bool:
    """Whether the run starts with a build that the budget of later runs does not allow for."""
    built = load_timing(build.folder) and has_target_artifacts(build.target)
    return not built or build.empty_runs > 0


def not_tested(reason: str, pending: int = 0) -> int:
    """End the step without an error. The gate shows it as not tested and stores no pass."""
    if log_directory := os.environ.get("BAUKIT_GATE_LOG_DIR"):
        Path(log_directory, f"{STEP}{NO_STORE_SUFFIX}").touch()
    print(f"mutants: 0 mutants tested, {reason}")
    if pending:
        note(f"skipped {pending} mutants")
    note(f"untested {reason}")
    return 0


def defer(reason: str, pending: int) -> int:
    print("mutants: run it by hand: make mutants-diff")
    return not_tested(f"{reason}; deferred to nightly", pending)


def end_unconfirmed_run(build: Build, mutants: int, pending: int) -> int:
    """Leaves the confirmation to the next run, until RUNS_WITHOUT_A_CONFIRMATION had no time."""
    runs = build.count_unconfirmed_run()
    not_tested(
        f"{mutants} caught but not confirmed: the time ended before their failed tests had passed "
        "without them",
        pending,
    )
    if runs < RUNS_WITHOUT_A_CONFIRMATION:
        return 0
    print(
        f"mutants: {runs} runs on this host had no time to confirm a caught mutant. Run "
        f"`python3 scripts/mutants.py diff --budget {LONG_BUDGET_SECONDS}` once, or raise "
        f"first_run in [quality.{BUDGET_KEY}] of {SETTINGS}."
    )
    return 1


def end_empty_run(build: Build, reason: str, help_with: str, pending: int) -> int:
    """The second run in a row that ends without a result fails."""
    runs = build.count_empty_run()
    not_tested(reason, pending)
    if runs < RUNS_WITHOUT_A_MUTANT:
        return 0
    print(f"mutants: {runs} runs in a row on this host tested no mutant, now because {reason}.")
    print(f"mutants: {help_with}")
    return 1


def end_without_verdict(build: Build, run: BudgetedRun, seconds: float) -> int:
    if run.unconfirmed:
        return end_unconfirmed_run(build, run.unconfirmed, len(run.pending))
    broken = f"; {run.uncompiled} mutants did not compile" if run.uncompiled else ""
    return end_empty_run(
        build,
        f"no mutant got a verdict in {seconds:.0f} s after the build{broken}",
        f"run `python3 scripts/mutants.py diff --budget {LONG_BUDGET_SECONDS}` once, or raise "
        f"first_run in [quality.{BUDGET_KEY}] of {SETTINGS}.",
        len(run.pending),
    )


@dataclass(frozen=True)
class Budget:
    """The seconds for the build, for the first mutant, and for the mutants of this run."""

    build: float
    first_run: float
    mutants: float


def build_in_time(build: Build, budget: Budget, pending: int) -> int | None:
    """Build the tests, so the budget of the mutants is theirs alone. The exit status, or None."""
    print(f"mutants: building the tests for up to {budget.build:.0f} s")
    started, since = time.monotonic(), time.time()
    status = build_tests(build, started + budget.build)
    if status is None:
        if finished := finished_units(build.target, since):
            return not_tested(
                f"the build of the tests did not finish in {budget.build:.0f} s; it got "
                f"{finished} steps further and the next run goes on from there",
                pending,
            )
        return end_empty_run(
            build,
            f"the build of the tests finished no crate in {budget.build:.0f} s",
            f"the limit of the build is too short for this computer. Raise build in "
            f"[quality.{BUDGET_KEY}] of {SETTINGS}, or run `python3 scripts/mutants.py build` "
            "once, which has no limit.",
            pending,
        )
    print(f"mutants: built the tests in {time.monotonic() - started:.0f} s")
    return 1 if status else None


def budgeted_diff(build: Build, order: list[Candidate], budget: Budget, baseline: bool) -> int:
    """Build the tests, then test mutants until the budget is used up."""
    if not order:
        print("mutants: the workspace has no mutants")
        note("checked 0 mutants")
        return 0
    state = ROOT / STATE
    inputs = Inputs.read()
    if (status := build_in_time(build, budget, len(order))) is not None:
        return status
    print(
        f"mutants: no timing from a full run yet; testing for up to {budget.mutants:.0f} s, and "
        f"for up to {max(budget.first_run, budget.mutants):.0f} s until one mutant was tested"
    )
    started = time.monotonic()
    progress = load_progress(state)
    ends = (started + budget.mutants, started + max(budget.first_run, budget.mutants))
    with shared_servers() as servers:
        run = BudgetedRun(servers, state, build, budget.first_run, *ends, progress, inputs)
        run.baseline = baseline and not baseline_passed(build, inputs)
        run.recover()
        listed = {candidate.key for candidate in order}
        progress.verdicts = {key: at for key, at in progress.verdicts.items() if key in listed}
        earlier = dict(progress.verdicts)
        if not (pending := pending_mutants(order, progress, inputs)):
            progress.start_round()
            pending = pending_mutants(order, progress, inputs)
        run.pending = pending
        run.confirm_earlier()
        run.run()
    seconds = time.monotonic() - started
    if run.failed:
        if run.settled == 0:
            progress.verdicts = earlier
            store_progress(state, progress)
        report(run.results(), ROOT)
        return 1
    if run.tested == 0 and (run.unconfirmed or run.pending):
        return end_without_verdict(build, run, seconds)
    status = report(run.results(), ROOT)
    left = sum(candidate.rank < Rank.LISTED for candidate in run.pending)
    print(
        f"mutants: tested {run.tested} in {seconds:.0f} s; {len(run.pending)} left, {left} of them "
        "in changed lines. Test every changed line by hand: make mutants-diff"
    )
    report_survivors_file(state)
    if run.tested == 0:
        return not_tested(f"none of the {run.uncompiled} mutants of this run compiles")
    note(f"checked {run.tested} mutants")
    note(f"skipped {len(run.pending)} mutants left for the next run")
    return status


def diff(arguments: argparse.Namespace) -> int:
    base = merge_base(arguments.base)
    patch = ROOT / STATE / BRANCH_PATCH
    patch.write_text(git("diff", f"--relative={WORKSPACE}", base, "--", WORKSPACE))
    changed = listed_mutants("--in-diff", str(patch))
    print(f"mutants: {len(changed)} in the diff since {base[:12]}")
    settings = tomllib.loads((ROOT / SETTINGS).read_text())
    if arguments.no_budget:
        if not changed:
            return no_mutants()
        with diff_build(settings) as build:
            return complete_diff(build, len(changed))
    try:
        return diff_in_time(arguments, settings, changed)
    except InUse:
        return not_tested("another gate of this product runs mutants on this host", len(changed))
    except DiskShort as short:
        return not_tested(str(short), len(changed))


def diff_in_time(arguments: argparse.Namespace, settings: dict, changed: list[dict]) -> int:
    configured, listed_first = budget_seconds(settings), first_files(settings)
    first = arguments.budget or configured["first_run"]
    later = arguments.budget or configured["later"]
    timing = full_timing(load_timing(ROOT / STATE))
    if (seconds := estimate_seconds(len(changed), timing)) is not None:
        if reason := deferral(len(changed), seconds, later):
            return defer(reason, len(changed))
        return estimated_diff(settings, Budget(configured["build"], first, later), len(changed))
    with diff_build(settings) as build:
        if reason := unmutated_tests_over(build, first):
            return defer(reason, len(changed))
        everything = listed_mutants()
        forget_removed_survivors(ROOT / STATE, everything)
        order = candidates(changed, everything, listed_first)
        budget = Budget(configured["build"], first, first if cold(build) else later)
        return budgeted_diff(build, order, budget, arguments.baseline)


def estimated_diff(settings: dict, budget: Budget, mutants: int) -> int:
    """Test every changed line, which fits the budget by the timing of a full run."""
    if mutants == 0:
        return no_mutants()
    with diff_build(settings) as build:
        status = build_in_time(build, budget, mutants)
        return complete_diff(build, mutants) if status is None else status


def no_mutants() -> int:
    note("empty the branch changes no line that has mutants")
    return 0


def complete_diff(build: Build, mutants: int) -> int:
    """Test every mutant of the changed lines, whatever it takes."""
    started = time.monotonic()
    patch = ROOT / STATE / BRANCH_PATCH
    status, outcomes = run_to_the_end(build, "diff", ["--in-diff", str(patch)])
    print(f"mutants: ran in {time.monotonic() - started:.0f} s")
    if status not in CARGO_FINISHED:
        return 1
    build.forget_empty_runs()
    note(f"checked {mutants} mutants")
    return report(outcomes, ROOT)


def build_once(_arguments: argparse.Namespace) -> int:
    """Finish the build that the gate starts from, without a time limit."""
    started = time.monotonic()
    with diff_build(tomllib.loads((ROOT / SETTINGS).read_text())) as build:
        if status := build_tests(build):
            return status
        build.forget_empty_runs()
    print(f"mutants: built the tests in {time.monotonic() - started:.0f} s")
    return 0


def run_to_the_end(build: Build, name: str, extra: list[str]) -> tuple[int | None, dict]:
    """Test the unmutated code and every selected mutant, and keep the survivors."""
    state = ROOT / STATE
    inputs = Inputs.read()
    output = state / name
    digests = {
        PurePosixPath(name).relative_to(WORKSPACE).as_posix(): digest
        for name, digest in inputs.files.items()
        if PurePosixPath(name).is_relative_to(WORKSPACE)
    }
    try:
        with shared_servers() as servers:
            status = cargo_mutants(servers, build, output, extra)
    except BaseException:
        restore_outcomes(output)
        drop_unproven(outcomes_path(output))
        raise
    finally:
        record_survivors(state, read_outcomes(output), digests)
        report_survivors_file(state)
    outcomes = read_outcomes(output)
    if status in CARGO_FINISHED:
        store_baseline(build.folder, outcomes, inputs.digest if inputs.unchanged() else None)
    return status, outcomes


def full(arguments: argparse.Namespace) -> int:
    state = ROOT / STATE
    extra = ["--shard", arguments.shard] if arguments.shard else []
    status, outcomes = run_to_the_end(checkout_build(), "full", extra)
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
    changed.add_argument(
        "--baseline",
        action="store_true",
        help="test the unmutated code first, unless it passed on the same inputs",
    )
    changed.set_defaults(handler=diff)
    tests = commands.add_parser("build", help="build what `diff` starts from, without a limit")
    tests.set_defaults(handler=build_once)
    everything = commands.add_parser("full", help="mutate the whole workspace")
    everything.add_argument("--shard", help="K/N, one of N shards counted from 0")
    everything.set_defaults(handler=full)
    arguments = parser.parse_args(argv)
    require_cargo_mutants()
    signal.signal(signal.SIGTERM, raise_interrupt)
    if signal.getsignal(signal.SIGHUP) != signal.SIG_IGN:
        signal.signal(signal.SIGHUP, raise_interrupt)
    try:
        with only_run(ROOT / STATE):
            return arguments.handler(arguments)
    except (InUse, DiskShort) as reason:
        raise SystemExit(f"mutants: {reason}") from None
    except KeyboardInterrupt:
        print("mutants: interrupted; the results so far are kept", file=sys.stderr)
        return INTERRUPTED_EXIT


if __name__ == "__main__":
    sys.stdout.reconfigure(line_buffering=True)
    sys.exit(main())
