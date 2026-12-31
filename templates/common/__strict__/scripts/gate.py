#!/usr/bin/env python3
"""Run gate steps as parallel lanes, select steps for --affected, and report timings.

The calling script owns the step commands. It lists its steps with
`<script> --list-steps` as lines of `name lane after mode tokens`, where
`after` and `tokens` are comma lists or `-`, a step answers to its name, its
lane and its tokens, and `mode` is `always` (also a
fast check under --affected), `selected` (runs when the full gate runs or a
token selects it), or `affected` (runs only under --affected). This runner
calls `<script> --step <name>` for each selected step. `--only NAME[,NAME...]`
plans just the named steps and the steps they run after, with the same locks,
timings and result cache as a full run.
"""

from __future__ import annotations

import argparse
import contextlib
import enum
import functools
import itertools
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import threading
import time
import tomllib
import uuid
from collections.abc import Callable, Iterable, Iterator, Mapping
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import TypeVar

from gate_admission import (
    Admission,
    admission_error,
    admission_limits,
    quiet_steps,
    quiet_steps_error,
)
from gate_compiler import (
    DEFAULT_NEXTEST_THREADS,
    choose_wrapper,
    compiler_settings_error,
    nextest_threads,
    sccache_server_error,
)
from gate_counts import (
    allow_empty_error,
    partial_steps,
    read_counts,
    uncounted_steps,
    untested_steps,
)
from gate_disk import disk_error
from gate_host import HostSampler
from gate_images import image_reads
from gate_keeper import DEVICE_OWNER_ENV, EMULATOR_HOST_ENV, MANUAL_STOP, Keeper, Teardown
from gate_locks import (
    CAPACITY_ENV,
    EMULATOR_HOST,
    EMULATOR_HOST_WAIT_ENV,
    EMULATOR_RESOURCE,
    POOL_POLL_SECONDS,
    CorePool,
    CountedRule,
    EmulatorHostLock,
    EmulatorSpan,
    HolderWait,
    Lease,
    Loans,
    LockWait,
    Need,
    ResourceLocks,
    ResourceRule,
    SlotLeases,
    SlotWaitError,
    SpanEntry,
    counted_for,
    counted_map,
    describe_holder,
    describe_waits,
    held_environment,
    parse_capacities,
    resource_map,
    resources_for,
    slot_group_of,
    slot_groups_error,
    unknown_resource_members,
)
from gate_main_branch import MainState, check_main
from gate_processes import LockBusyError, end_process_trees, never, watched_output
from gate_remote import (
    MISE_FILE,
    NO_HOST_EXIT,
    REMOTE_DIRECTORY,
    SWITCH_PREFER,
    SWITCH_VARIABLE,
    GateFacts,
    HostQuestion,
    NoQuestion,
    OpenRequest,
    Remote,
    SlotReturns,
    claimed_hosts,
    host_question,
    local_pins_error,
    open_remote,
    remote_error,
    remote_switch_error,
    request_file,
    rerun_jobs,
    write_request,
)
from gate_remote_host import SHARD_VARIABLE
from gate_results import (
    EMULATOR_VARIABLES,
    CachedRun,
    CacheRequest,
    InputMap,
    Machinery,
    ResultCache,
    StepSpec,
    cache_stats,
    cached_steps,
    open_cache,
    run_git,
    shared_history_file,
    step_environment,
    write_cache_stats,
)
from gate_results import settings_error as cache_settings_error
from gate_sched import (
    JOBSERVER_JOBS_VARIABLE,
    SHORT_STEP_SECONDS,
    Priority,
    StartOrder,
    StepCost,
    add_run,
    is_short,
    jobserver,
    jobserver_enabled,
    jobserver_environment,
    jobserver_error,
    median_seconds,
    merge_history,
    parse_history,
    ramping_memory,
    remaining_seconds,
    render_history,
    seconds_before,
    step_costs,
    step_costs_error,
)
from gate_timing import (
    TEST_REPORT_DIRECTORY,
    TEST_REPORT_VARIABLE,
    TIMINGS_JSON,
    RunRecord,
    StepRecord,
    lane_budget,
    lane_budget_error,
    lane_budget_verdict,
    pre_gate_wait,
    write_timings,
)
from process_runner import run_process, running_process, start_process, wait_for_end

MODES = ("always", "selected", "affected")
DEFAULT_BUDGET_MINUTES = {"full": 10, "affected": 5}
DEFAULT_WORKER_MEMORY_MB = 1024
DEFAULT_ANDROID_EMULATORS = 2
CORES_PER_EMULATOR = 2
CORES_PER_BROWSER_WORKER = 2
DEFAULT_MAX_CORES = {"android-boot": 4, "android-e2e": 8}
BROWSER_STEPS = frozenset({"playwright", "webkit-repeats"})
# Cores the gate granted an emulator step; android-env.sh trusts them over host load at boot.
EMULATOR_GRANT_VARIABLE = "BAUKIT_GATE_EMULATOR_CORES_GRANTED"
DEVICE_BROKER_VARIABLE = "BAUKIT_QA_DEVICE_BROKER"
HOST_LOCK_HELD = "held"
HOST_LOCK_FALLBACK = "fallback"
HOST_LOCK_REQUEST_SUFFIX = ".needs-host-lock"
RUN_ID_VARIABLE = "BAUKIT_GATE_RUN_ID"
EMULATOR_STEPS = frozenset({"android-boot", "android-e2e"})
AnyRule = TypeVar("AnyRule", ResourceRule, CountedRule)
EMULATOR_RESOURCES = frozenset({EMULATOR_RESOURCE, "emulator-browser"})
ANDROID_ENGINE_VARIABLE = "BAUKIT_QA_ANDROID_ENGINE"
DEFAULT_ANDROID_ENGINE = "google"
GOOGLE_ONLY_TAG = "google-only"
NO_FLOW_EXIT = 1
FLOW_FOLDER = Path("mobile/.maestro")
FLOW_TAGS_SCRIPT = Path("mobile/scripts/qa/maestro-tags.py")
EMULATOR_WAITS = ("rust-clippy", "rust-tests", "fuzz", "kani", "playwright", "webkit-repeats")
DEFAULT_WAITS_FOR = {"android-boot": EMULATOR_WAITS, "android-e2e": EMULATOR_WAITS}
INTERRUPTED_EXIT = 130
PREFIXER = Path(__file__).with_name("gate_timing.py")
REMOTE_RUNNER = Path(__file__).with_name("gate_remote.py")
# Seconds the log prefixer gets to drain after its step ended; a background child that keeps
# the pipe open leaves it running instead.
PREFIX_DRAIN_SECONDS = 5
# Starting step -> (step that stops the resource itself, unlisted step that stops it otherwise).
STOP_STEP = "android-stop"
TEARDOWNS = {"android-boot": ("android-e2e", STOP_STEP)}
TEARDOWN_LOG = "teardown.log"
FAILURE_TAIL_LINES = 40
HOST_LOG = "host.log"
CACHE_STATS = "cache-stats.json"
# A step that passed without checking anything leaves <step>.no-store in the log directory.
NO_STORE_SUFFIX = ".no-store"
PASSED = "passed"
# The step ended without an error and without doing its check: an `untested` count record.
NOT_TESTED = "not tested"
ENDED_WELL = {PASSED, NOT_TESTED}
NOT_RUN = "not run"
INTERRUPTED = "interrupted"
# Seconds a step's process tree gets after SIGTERM before SIGKILL, and lanes get to wind down.
INTERRUPT_GRACE_SECONDS = 30
INTERRUPT_GRACE_VARIABLE = "BAUKIT_GATE_INTERRUPT_GRACE_SECONDS"
# Also how often the main thread wakes: a signal that hits a lane thread runs its handler only then.
CANCEL_POLL_SECONDS = 0.2
LANE_POLL_SECONDS = 0.02
LANE_END_SECONDS = 30.0
LAST_GRACE_SECONDS = 2.0
FAST_LANE = "fast"
TIERS = ("full", "release")
DEFAULT_TIER = "full"
RUST_PACKAGES_VARIABLE = "BAUKIT_GATE_RUST_PACKAGES"
ALL_PACKAGES = "all"
NO_PACKAGES = "none"
RUST_TOKENS = frozenset({"backend", "kani", "rust-tests"})
ONLY_REASON = "named by --only"
# A full tier runs a release-only step when a path changed since the merge base with this ref
# selects it.
TIER_BASE = "origin/main"
FAST_LANE_FAILED = f"{NOT_RUN} (fast lane failed)"
LIGHT_LANES = frozenset({FAST_LANE})
STEP_FIELD_COUNT = 5
GENERIC_SHARED = (
    "**/Cargo.lock",
    "**/pnpm-lock.yaml",
    "**/package-lock.json",
    "**/package.json",
    "**/pnpm-workspace.yaml",
    "**/rust-toolchain",
    "**/rust-toolchain.toml",
    "**/.cargo/**",
    "**/migrations/**",
    "baukit.toml",
    "limits.json",
    "scripts/**",
    "Makefile",
    "mise.toml",
    ".github/**",
    "compose.yaml",
)


@dataclass(frozen=True)
class BudgetLimit:
    minutes: int
    mode: str


@dataclass(frozen=True)
class RunContext:
    command: list[str]
    log_directory: Path
    environment: dict[str, str]
    worker_caps: dict[str, int] = field(default_factory=dict)
    nextest_threads: int = DEFAULT_NEXTEST_THREADS
    cached: CachedRun = field(default_factory=CachedRun)
    costs: dict[str, StepCost] = field(default_factory=dict)
    jobserver_jobs: int = 0
    shared_history: Path | None = None
    remote: Remote = field(default_factory=Remote)
    emulator_steps: frozenset[str] = frozenset()
    slot_returns: SlotReturns = field(default_factory=lambda: SlotReturns(Remote(), Path()))


@dataclass(frozen=True)
class Step:
    name: str
    lane: str
    after: tuple[str, ...]
    mode: str
    tokens: frozenset[str]


@dataclass(frozen=True)
class HostSharing:
    locks: ResourceLocks | None = None
    resources: list[ResourceRule] = field(default_factory=list)
    waits: dict[str, tuple[str, ...]] = field(default_factory=dict)
    sampler: HostSampler | None = None
    leases: SlotLeases | None = None
    counted: list[CountedRule] = field(default_factory=list)
    slot_groups: dict[str, str] = field(default_factory=dict)
    admission: Admission | None = None
    emulator_span: EmulatorSpan | None = None

    def counted_by(self, step: Step) -> list[CountedRule]:
        """The counted resources the step leases a slot of, alone or with its slot group."""
        group = self.slot_groups.get(step.name)
        return [
            replace(rule, group=group) for rule in counted_for({step.name, step.lane}, self.counted)
        ]


@dataclass
class Selection:
    full: bool
    reasons: list[str]
    tokens: set[str] = field(default_factory=set)


@dataclass(frozen=True)
class PlannedStep:
    step: Step
    reason: str


def split_list(value: str) -> tuple[str, ...]:
    return () if value == "-" else tuple(item for item in value.split(",") if item)


def parse_steps(text: str) -> list[Step]:
    steps = []
    for number, line in enumerate(text.splitlines(), start=1):
        if not line.strip():
            continue
        fields = line.split()
        if len(fields) != STEP_FIELD_COUNT:
            raise ValueError(
                f"step line {number} needs name, lane, after, mode and tokens: {line!r}"
            )
        name, lane, after, mode, tokens = fields
        if mode not in MODES:
            raise ValueError(f"step {name} has unknown mode {mode}")
        steps.append(
            Step(name, lane, split_list(after), mode, frozenset({name, lane, *split_list(tokens)}))
        )
    names = {step.name for step in steps}
    if len(names) != len(steps):
        raise ValueError("step names must be unique")
    for step in steps:
        unknown = [dependency for dependency in step.after if dependency not in names]
        if unknown:
            raise ValueError(f"step {step.name} runs after unknown steps: {', '.join(unknown)}")
    return steps


@functools.cache
def glob_pattern(glob: str) -> re.Pattern[str]:
    parts = []
    index = 0
    while index < len(glob):
        if glob.startswith("**/", index):
            parts.append("(?:.*/)?")
            index += 3
        elif glob.startswith("**", index):
            parts.append(".*")
            index += 2
        elif glob[index] == "*":
            parts.append("[^/]*")
            index += 1
        elif glob[index] == "?":
            parts.append("[^/]")
            index += 1
        else:
            parts.append(re.escape(glob[index]))
            index += 1
    return re.compile("".join(parts))


def matches(glob: str, path: str) -> bool:
    return glob_pattern(glob).fullmatch(path) is not None


def glob_as_path(glob: str) -> str:
    """Spell a glob as a path whose wildcards only an equal or wider wildcard matches."""
    return glob.replace("**", "\x02/\x02").replace("*", "\x01\x01").replace("?", "\x01")


def narrows(specific: str, broad: str) -> bool:
    """Whether every path `specific` matches also matches `broad`, and the two differ."""
    return specific != broad and matches(broad, glob_as_path(specific))


def base_token(token: str) -> str:
    return token.partition(":")[0]


@dataclass(frozen=True)
class PathSelection:
    reason: str
    globs: tuple[str, ...] = ()
    full: bool = False


def without_replaced(globs: tuple[str, ...], replaces: tuple[str, ...]) -> tuple[str, ...]:
    """The globs without those that a narrower one in `replaces` replaces."""
    replacing = [glob for glob in globs if glob in replaces]
    return tuple(glob for glob in globs if not any(narrows(own, glob) for own in replacing))


def select_path(
    path: str,
    affected: Mapping[str, list[str]],
    shared: list[str],
    docs_only: tuple[str, ...],
    replaces: tuple[str, ...] = (),
) -> PathSelection:
    """Decide what one changed path selects: a full gate, the tokens of its globs, or no tokens."""
    docs_glob = next((glob for glob in docs_only if matches(glob, path)), None)
    if docs_glob is not None:
        return PathSelection(f"{path} matches docs_only {docs_glob}: fast checks only")
    globs = tuple(glob for glob in affected if matches(glob, path))
    shared_glob = next(
        (
            glob
            for glob in shared
            if matches(glob, path) and not any(narrows(own, glob) for own in globs)
        ),
        None,
    )
    if shared_glob is not None:
        return PathSelection(f"{path} matches shared path {shared_glob}: full gate", full=True)
    if not globs:
        return PathSelection(f"{path} matches no quality.affected glob: full gate", full=True)
    return PathSelection("", without_replaced(globs, replaces))


def select(
    changed: list[str],
    affected: dict[str, list[str]],
    shared: list[str],
    docs_only: tuple[str, ...] = (),
    replaces: tuple[str, ...] = (),
) -> Selection:
    if not changed:
        return Selection(False, ["no changed files: fast checks only"])
    tokens: set[str] = set()
    reasons = []
    for path in changed:
        chosen = select_path(path, affected, shared, docs_only, replaces)
        if chosen.full:
            return Selection(True, [chosen.reason])
        if not chosen.globs:
            reasons.append(chosen.reason)
            continue
        for glob in chosen.globs:
            tokens.update(affected[glob])
            names = ", ".join(affected[glob]) or "fast checks only"
            reasons.append(f"{path} matches {glob}: {names}")
    return Selection(False, reasons, tokens)


def input_map(settings: dict) -> InputMap:
    """The cache's view of `select_path`: a path's base tokens, or None for a full gate, and the
    paths whose tokens name every reader, because only replacing globs select them."""
    affected = settings.get("quality", {}).get("affected", {})
    shared = shared_paths(settings)
    docs_only = docs_only_paths(settings)
    replaces = replacing_globs(settings)

    def tokens_of(path: str) -> frozenset[str] | None:
        chosen = select_path(path, affected, shared, docs_only, replaces)
        if chosen.full:
            return None
        return frozenset(base_token(token) for glob in chosen.globs for token in affected[glob])

    def names_every_reader(path: str) -> bool:
        globs = select_path(path, affected, shared, docs_only, replaces).globs
        return bool(globs) and set(globs) <= set(replaces)

    return InputMap(tokens_of, names_every_reader)


def unknown_tokens(affected: dict[str, list[str]], steps: list[Step]) -> list[str]:
    known = set().union(*(step.tokens for step in steps)) if steps else set()
    return sorted(
        {
            token
            for tokens in affected.values()
            for token in tokens
            if base_token(token) not in known
        }
    )


def plan(steps: list[Step], selection: Selection) -> list[PlannedStep]:
    if selection.full:
        return [PlannedStep(step, "full gate") for step in steps if step.mode != "affected"]
    wanted = {base_token(token) for token in selection.tokens}
    planned = []
    for step in steps:
        if step.mode in ("always", "affected"):
            planned.append(PlannedStep(step, "fast check"))
            continue
        hits = sorted(step.tokens & wanted)
        if hits:
            planned.append(PlannedStep(step, f"selected by {', '.join(hits)}"))
    return planned


def release_only_steps(settings: dict) -> frozenset[str]:
    return frozenset(settings.get("quality", {}).get("tiers", {}).get("release_only", []))


def release_run_only_steps(settings: dict) -> frozenset[str]:
    return frozenset(settings.get("quality", {}).get("tiers", {}).get("release_run_only", []))


def tiers_error(settings: dict, steps: list[Step]) -> str | None:
    tiers = settings.get("quality", {}).get("tiers", {})
    unknown_keys = sorted(set(tiers) - {"release_only", "release_run_only"})
    if unknown_keys:
        return f"gate: quality.tiers has unknown keys: {', '.join(unknown_keys)}"
    modes = {step.name: step.mode for step in steps}
    unknown = sorted(name for name in release_only_steps(settings) if name not in modes)
    if unknown:
        return f"gate: quality.tiers.release_only names unknown steps: {', '.join(unknown)}"
    unselected = sorted(name for name in release_only_steps(settings) if modes[name] != "selected")
    if unselected:
        return (
            "gate: quality.tiers.release_only names steps that are not of mode selected: "
            + ", ".join(unselected)
        )
    unlisted = sorted(release_run_only_steps(settings) - release_only_steps(settings))
    if unlisted:
        return (
            "gate: quality.tiers.release_run_only names steps that release_only does not list: "
            + ", ".join(unlisted)
        )
    return None


def merge_base_changes(base: str) -> list[str] | None:
    """Paths changed since the merge base with `base`, or None when there is no merge base."""
    result = run_process(
        ["git", "merge-base", base, "HEAD"], capture_output=True, text=True, check=False
    )
    if result.returncode != 0:
        return None
    return changed_files(result.stdout.strip())


def tier_selection(changed: list[str] | None, settings: dict, base: str) -> Selection:
    """Which release-only steps a full tier runs: those the changed paths select."""
    if changed is None:
        return Selection(True, [f"no merge base with {base}: release-only steps run"])
    selection = select(
        changed,
        settings.get("quality", {}).get("affected", {}),
        shared_paths(settings),
        docs_only_paths(settings),
        replacing_globs(settings),
    )
    if not changed:
        selection.reasons = [f"no changes since the merge base with {base}"]
    return selection


def apply_tier(
    planned: list[PlannedStep], release_only: frozenset[str], selection: Selection
) -> tuple[list[PlannedStep], list[str]]:
    """Keep the release-only steps the selection reaches; return the rest as skip lines."""
    wanted = {base_token(token) for token in selection.tokens}
    kept, skipped = [], []
    for item in planned:
        step = item.step
        hits = sorted(step.tokens & wanted)
        if step.name not in release_only:
            kept.append(item)
        elif selection.full:
            kept.append(PlannedStep(step, "release-only, a change forces the full gate"))
        elif hits:
            kept.append(PlannedStep(step, f"release-only, selected by {', '.join(hits)}"))
        else:
            skipped.append(f"{step.lane}/{step.name} (release-only, no changed path maps to it)")
    return kept, skipped


def leave_out_release_run_steps(
    planned: list[PlannedStep], release_run_only: frozenset[str]
) -> tuple[list[PlannedStep], list[str]]:
    kept = [item for item in planned if item.step.name not in release_run_only]
    skipped = [
        f"{item.step.lane}/{item.step.name} (runs only with --tier release)"
        for item in planned
        if item.step.name in release_run_only
    ]
    return kept, skipped


def workspace_members(
    metadata: dict, repository_root: Path
) -> tuple[dict[str, str], dict[str, set[str]]]:
    members = {}
    for package in metadata["packages"]:
        if package["id"] not in metadata["workspace_members"]:
            continue
        directory = Path(package["manifest_path"]).resolve().parent
        members[package["name"]] = directory.relative_to(repository_root.resolve()).as_posix()
    dependents: dict[str, set[str]] = {name: set() for name in members}
    for package in metadata["packages"]:
        if package["name"] not in members:
            continue
        for dependency in package["dependencies"]:
            if dependency["name"] in members and dependency.get("path"):
                dependents[dependency["name"]].add(package["name"])
    return members, dependents


def affected_packages(
    changed: list[str], workspace: str, members: dict[str, str], dependents: dict[str, set[str]]
) -> list[str] | None:
    """Return the changed workspace packages and their reverse dependencies, or None for all."""
    chosen: set[str] = set()
    for path in changed:
        if not (path + "/").startswith(workspace.rstrip("/") + "/"):
            continue
        owners = [name for name, directory in members.items() if path.startswith(directory + "/")]
        if not owners:
            return None
        chosen.add(max(owners, key=lambda name: len(members[name])))
    pending = list(chosen)
    while pending:
        for dependent in dependents.get(pending.pop(), ()):
            if dependent not in chosen:
                chosen.add(dependent)
                pending.append(dependent)
    return sorted(chosen)


def rust_scope(
    changed: list[str],
    tokens: frozenset[str],
    workspace: str,
    members: dict[str, str],
    dependents: dict[str, set[str]],
) -> str:
    """The crates an affected run works on: names, ALL_PACKAGES or NO_PACKAGES."""
    if not tokens:
        return NO_PACKAGES
    if tokens & RUST_TOKENS:
        return " ".join(
            affected_packages(changed, workspace, members, dependents) or [ALL_PACKAGES]
        )
    in_crates = [
        path
        for path in changed
        if any(path.startswith(directory + "/") for directory in members.values())
    ]
    packages = affected_packages(in_crates, workspace, members, dependents)
    return " ".join(packages or [NO_PACKAGES])


def total_memory_mb(meminfo: Path = Path("/proc/meminfo")) -> int | None:
    try:
        text = meminfo.read_text()
    except OSError:
        return None
    match = re.search(r"^MemTotal:\s+(\d+) kB", text, re.MULTILINE)
    return int(match[1]) // 1024 if match else None


def split_workers(cores: int, lanes: int, memory_mb: int | None, worker_memory_mb: int) -> int:
    lanes = max(1, lanes)
    share = max(1, cores // lanes)
    if memory_mb is not None and worker_memory_mb > 0:
        share = min(share, max(1, memory_mb // (worker_memory_mb * lanes)))
    return share


def is_light(step: Step, light: frozenset[str]) -> bool:
    return step.lane in LIGHT_LANES or step.lane in light or step.name in light


def heavy_lanes(planned: list[PlannedStep], light: frozenset[str] = frozenset()) -> list[str]:
    lanes = []
    for item in planned:
        if not is_light(item.step, light) and item.step.lane not in lanes:
            lanes.append(item.step.lane)
    return lanes


def unknown_light(light: frozenset[str], steps: list[Step]) -> list[str]:
    known = {step.name for step in steps} | {step.lane for step in steps}
    return sorted(light - known)


@dataclass(frozen=True)
class EmulatorReserve:
    """Cores held back for emulator steps, and the steps that count as emulator steps."""

    cores: int
    steps: frozenset[str] = EMULATOR_STEPS


class Holds(enum.Enum):
    """The held-back cores a waiting step leaves alone: emulator steps take the reserve held
    for them, steps with a minimum skip each other's holds. The ASKED members are for a short
    step: it leaves only the cores alone that a step already asked for."""

    ALL = "all"
    ASKED = "asked"
    RESERVE = "reserve"
    ASKED_RESERVE = "asked reserve"
    NONE = "none"


class CoreBudget:
    """One pool of cores that every heavy step draws its workers from while it runs."""

    def __init__(
        self,
        cores: int,
        memory_mb: int | None,
        worker_memory_mb: int,
        emulators: EmulatorReserve,
        pool: CorePool | None = None,
    ):
        self.cores = max(1, cores)
        self.pool = pool
        self.free = self.cores
        self.memory_mb = memory_mb
        self.worker_memory_mb = worker_memory_mb
        self.emulator_cores = min(self.cores, max(1, emulators.cores))
        self.emulator_steps = emulators.steps
        self.reserved = 0
        self.reserve_asked = 0
        self.minimums: dict[str, int] = {}
        self.maximums: dict[str, int] = {}
        self.held_for_minimums = 0
        self.minimums_asked = 0
        self.asked: set[str] = set()
        self.debt = 0
        self.order = StartOrder()
        self.condition = threading.Condition()
        self.cancelled = threading.Event()

    def cancel(self) -> None:
        with self.condition:
            self.cancelled.set()
            self.condition.notify_all()

    def reserve(self, cores: int, *, asked: bool = True) -> None:
        """Hold cores back from other steps while an emulator step waits for its reserve. Steps
        that borrow may use them until it has `asked`."""
        with self.condition:
            self.reserved = min(self.cores - 1, max(0, cores))
            self.reserve_asked = self.reserved if asked else 0
            self.condition.notify_all()

    def require_minimums(self, minimums: dict[str, int]) -> None:
        """Set each named step's minimum cores, clamped to the budget."""
        self.minimums = {name: min(self.cores, max(1, cores)) for name, cores in minimums.items()}

    def cap_cores(self, maximums: dict[str, int]) -> None:
        """Set each named step's most worker cores; the rest stays free for other steps."""
        self.maximums = {name: max(1, cores) for name, cores in maximums.items()}

    def capped(self, name: str, cores: int) -> int:
        return min(cores, self.maximums.get(name, cores))

    def hold_for_minimums(self, cores: int, asked: int | None = None) -> None:
        """Hold cores back from other steps while steps with a minimum wait for it. Steps that
        borrow leave only the `asked` ones alone, by default all."""
        with self.condition:
            self.held_for_minimums = max(0, cores)
            self.minimums_asked = self.held_for_minimums if asked is None else max(0, asked)
            self.condition.notify_all()

    def held_back(self, holds: Holds) -> int:
        held = {
            Holds.ALL: self.reserved + self.held_for_minimums,
            Holds.ASKED: self.reserve_asked + self.minimums_asked,
            Holds.RESERVE: self.reserved,
            Holds.ASKED_RESERVE: self.reserve_asked,
            Holds.NONE: 0,
        }[holds]
        return min(self.cores - 1, held)

    def share(self, lanes: int) -> int:
        cores = self.cores if self.pool is None else self.pool.fair_share()
        return split_workers(cores, lanes, self.memory_mb, self.worker_memory_mb)

    def weighted_share(
        self, lanes: int, seconds: int, total_seconds: int, cap: int | None = None
    ) -> int:
        even = self.share(lanes)
        if seconds <= 0 or total_seconds <= 0:
            return even if cap is None else min(even, cap)
        ceiling = self.share(1)
        weighted = -(-ceiling * seconds // total_seconds)
        share = max(even, min(ceiling, weighted, max(1, self.available())))
        return share if cap is None else min(share, cap)

    def acquire(
        self,
        want: int,
        minimum: int = 1,
        *,
        debt: int = 0,
        holds: Holds = Holds.ALL,
        priority: Priority | None = None,
    ) -> int:
        """Steps with a configured minimum skip each other's holds, so two of them
        never wait on cores held for the other. Waiting steps take cores in priority order.
        `debt` cores are charged once the step starts, even past zero; later steps wait
        until releases repay them. The grant includes the debt."""
        want = min(self.cores, max(1, want))
        minimum = min(want, max(1, minimum))
        debt = max(0, debt)

        def usable() -> int:
            return self.free - self.held_back(holds)

        def fits() -> bool:
            return usable() >= minimum

        def only_held() -> bool:
            return usable() < minimum <= self.free

        local = self.pool is None
        checks = (fits, only_held) if local else ()
        ticket = self.order.join(priority or Priority(), *checks)
        try:
            if not local:
                held_back = functools.partial(self.held_back, holds)
                return self.acquire_from_pool(want, minimum, held_back, ticket, debt)
            with self.condition:
                self.condition.wait_for(
                    lambda: (fits() and self.order.turn(ticket)) or self.stops(ticket)
                )
                granted = max(0, min(want, usable())) if fits() else 0
                if granted == 0:
                    return 0
                self.free -= granted + debt
                return granted + debt
        finally:
            self.order.leave(ticket)
            with self.condition:
                self.condition.notify_all()

    def stops(self, ticket: int) -> bool:
        """Whether the step waits for cores no longer."""
        return self.cancelled.is_set() or self.order.left(ticket)

    def wake(self) -> None:
        with self.condition:
            self.condition.notify_all()

    def acquire_from_pool(
        self, want: int, minimum: int, held_back: Callable[[], int], ticket: int, debt: int = 0
    ) -> int:
        """Leave the cores held back for other steps of this gate in the shared pool, where another
        gate may take them. The pool has no negative count, so this gate keeps the debt and its
        other steps see the pool that much smaller."""
        pool = self.pool
        if pool is None:
            return 0
        while not self.stops(ticket):
            with self.condition:
                held = held_back()
                free = pool.available() - self.debt
                usable = free - held
                self.order.report(ticket, usable >= minimum, held=usable < minimum <= free)
                if usable >= minimum and self.order.turn(ticket):
                    if held or self.debt:
                        want = min(want, usable)
                    break
                self.condition.wait(POOL_POLL_SECONDS)
        else:
            return 0
        granted = pool.acquire(want, minimum)
        if granted == 0:
            return 0
        with self.condition:
            self.debt += debt
        return granted + debt

    def available(self) -> int:
        if self.pool is not None:
            return self.pool.available() - self.debt
        with self.condition:
            return self.free

    def release(self, cores: int, debt: int = 0) -> None:
        """Return a grant from `acquire`, `debt` the same as asked for."""
        if self.pool is not None:
            self.pool.release(cores - debt)
            with self.condition:
                self.debt -= debt
                self.condition.notify_all()
            return
        with self.condition:
            self.free += cores
            self.condition.notify_all()


def read_history(path: Path) -> dict[str, list[int]]:
    try:
        return parse_history(path.read_text())
    except (OSError, UnicodeDecodeError):
        return {}


def read_histories(local: Path, shared: Path | None) -> dict[str, list[int]]:
    return merge_history(read_history(shared) if shared else {}, read_history(local))


def write_history(path: Path, history: dict[str, list[int]]) -> None:
    """Replace the file whole, through a scratch file no other gate writes."""
    scratch = path.with_name(f"{path.name}.{os.getpid()}.{threading.get_ident()}.tmp")
    scratch.write_text(render_history(history))
    os.replace(scratch, path)


def read_expected_seconds(path: Path, names: set[str] | None = None) -> dict[str, int]:
    """Map each step to the median of its last passed times."""
    return {
        name: median_seconds(runs)
        for name, runs in read_history(path).items()
        if names is None or name in names
    }


def budget_report(
    timings: dict[str, int],
    lanes: dict[str, list[str]],
    lane_seconds: dict[str, int],
    wall: int,
    limit: BudgetLimit,
) -> list[str]:
    lines = ["gate: step timings, slowest first"]
    width = max((len(name) for name in timings), default=4)
    for name, seconds in sorted(timings.items(), key=lambda item: (-item[1], item[0])):
        lines.append(f"  {name.ljust(width)}  {seconds:>6} s")
    for lane, seconds in sorted(lane_seconds.items(), key=lambda item: (-item[1], item[0])):
        lines.append(f"gate: lane {lane} took {seconds} s")
    budget = limit.minutes * 60
    if wall <= budget:
        lines.append(f"gate: {wall} s is within the {limit.minutes} minute {limit.mode} budget")
        return lines
    lines.append(
        f"gate: warning: {wall} s is over the {limit.minutes} minute {limit.mode} budget "
        f"by {wall - budget} s"
    )
    slowest = max(lane_seconds, key=lambda lane: lane_seconds[lane], default=None)
    if slowest is not None:
        over = sorted(lanes.get(slowest, []), key=lambda name: -timings.get(name, 0))
        steps = ", ".join(f"{name} {timings.get(name, 0)} s" for name in over)
        lines.append(f"gate: warning: lane {slowest} set the wall time: {steps}")
    return lines


def queue_report(queued: dict[str, int]) -> list[str]:
    """List the seconds each step waited for admission, leases, locks and cores."""
    waits = {name: seconds for name, seconds in queued.items() if seconds > 0}
    if not waits:
        return []
    width = max(len(name) for name in waits)
    lines = [f"gate: queue time before steps ran, {sum(waits.values())} s in all"]
    for name, seconds in sorted(waits.items(), key=lambda item: (-item[1], item[0])):
        lines.append(f"  {name.ljust(width)}  {seconds:>6} s queued")
    return lines


def protected_spec_violations(spec_directory: Path) -> list[str]:
    violations = []
    for spec in sorted(spec_directory.glob("qa-*.spec.ts")):
        if "@logic" in spec.read_text(encoding="utf-8"):
            violations.append(f"{spec}: protected qa specs run on every project; remove @logic")
    return violations


def changed_files(base: str) -> list[str]:
    merge_base = git("merge-base", base, "HEAD") or base
    tracked = git("diff", "--name-only", "--no-renames", merge_base).splitlines()
    untracked = git("ls-files", "--others", "--exclude-standard").splitlines()
    return sorted(set(tracked) | set(untracked))


def git(*arguments: str) -> str:
    result = run_process(["git", *arguments], capture_output=True, text=True, check=False)
    if result.returncode != 0:
        raise SystemExit(f"gate: git {' '.join(arguments)} failed: {result.stderr.strip()}")
    return result.stdout.strip()


def load_settings(path: Path) -> dict:
    with path.open("rb") as source:
        return tomllib.load(source)


def shared_paths(settings: dict) -> list[str]:
    quality = settings.get("quality", {})
    openapi = settings.get("openapi", {})
    paths = list(GENERIC_SHARED)
    if "schema" in openapi:
        paths.append(openapi["schema"])
        paths.append(str(Path(openapi["schema"]).parent / "mcp-tools.json"))
    paths.extend(openapi.get("consumers", []))
    paths.extend(quality.get("shared", []))
    return paths


def replacing_globs(settings: dict) -> tuple[str, ...]:
    """The `quality.affected` globs that replace the wider ones instead of adding to them."""
    return tuple(settings.get("quality", {}).get("affected_replaces", []))


def replacing_globs_error(settings: dict) -> str | None:
    affected = settings.get("quality", {}).get("affected", {})
    unknown = [glob for glob in replacing_globs(settings) if glob not in affected]
    if not unknown:
        return None
    return "gate: quality.affected_replaces names globs that quality.affected lacks: " + ", ".join(
        unknown
    )


def docs_only_paths(settings: dict) -> tuple[str, ...]:
    return tuple(settings.get("quality", {}).get("docs_only", []))


def light_settings(settings: dict) -> frozenset[str]:
    return frozenset(settings.get("quality", {}).get("light", []))


def emulator_count(settings: dict, environment: dict[str, str]) -> int:
    return int(
        environment.get("BAUKIT_QA_ANDROID_EMULATORS")
        or settings.get("quality", {}).get("android_emulators", DEFAULT_ANDROID_EMULATORS)
    )


def emulator_cores(settings: dict, environment: dict[str, str]) -> int:
    configured = environment.get("BAUKIT_GATE_EMULATOR_CORES") or settings.get("quality", {}).get(
        "emulator_cores"
    )
    if configured:
        return int(configured)
    return CORES_PER_EMULATOR * emulator_count(settings, environment)


def min_cores(settings: dict) -> dict[str, int]:
    return dict(settings.get("quality", {}).get("min_cores", {}))


def max_cores(settings: dict) -> dict[str, int]:
    return dict(settings.get("quality", {}).get("max_cores", {}))


@dataclass(frozen=True)
class CoreCaps:
    """The most worker cores of each step, and the steps whose cap is a default."""

    cores: dict[str, int]
    defaults: frozenset[str]


def core_caps(settings: dict, names: Iterable[str], environment: dict[str, str]) -> CoreCaps:
    """The product's own caps, and the defaults of the named steps it does not cap.

    A default steps aside for whatever else asks for more cores: the step's minimum and the cores
    its emulators need. A browser step gets the cores its most browser workers use.
    """
    configured = max_cores(settings)
    minimums = min_cores(settings)
    browsers = CORES_PER_BROWSER_WORKER * most_browser_workers(settings)
    emulators = max(
        emulator_cores(settings, environment),
        CORES_PER_EMULATOR * emulator_count(settings, environment),
    )
    defaults = {
        name: max(
            minimums.get(name, 1),
            browsers if name in BROWSER_STEPS else max(DEFAULT_MAX_CORES[name], emulators),
        )
        for name in names
        if name in BROWSER_STEPS | DEFAULT_MAX_CORES.keys() and name not in configured
    }
    return CoreCaps(configured | defaults, frozenset(defaults))


def core_table_error(settings: dict, steps: list[Step], key: str) -> str | None:
    configured = settings.get("quality", {}).get(key, {})
    if not isinstance(configured, dict):
        return f"gate: quality.{key} must be a table of step names to positive integers"
    names = {step.name for step in steps}
    for name, cores in configured.items():
        if name not in names:
            return f"gate: quality.{key} names unknown step {name}"
        if isinstance(cores, bool) or not isinstance(cores, int) or cores < 1:
            return f"gate: quality.{key}.{name} must be a positive integer, got {cores!r}"
    return None


def min_cores_error(settings: dict, steps: list[Step]) -> str | None:
    return core_table_error(settings, steps, "min_cores")


def max_cores_error(settings: dict, steps: list[Step]) -> str | None:
    error = core_table_error(settings, steps, "max_cores")
    if error is not None:
        return error
    minimums = min_cores(settings)
    for name, cap in max_cores(settings).items():
        if minimums.get(name, 0) > cap:
            return f"gate: quality.max_cores.{name} {cap} is below its min_cores {minimums[name]}"
    return None


def emulator_steps(settings: dict, environment: dict[str, str]) -> frozenset[str]:
    if environment.get(DEVICE_BROKER_VARIABLE):
        return frozenset()
    return local_emulator_steps(settings)


def local_emulator_steps(settings: dict) -> frozenset[str]:
    return EMULATOR_STEPS | frozenset(settings.get("quality", {}).get("emulator_steps", []))


def uses_local_emulators(settings: dict, environment: Mapping[str, str]) -> bool:
    """Whether the Android steps start Google's emulator, as in android.sh."""
    configured = settings.get("quality", {}).get("android_engine", DEFAULT_ANDROID_ENGINE)
    engine = environment.get(ANDROID_ENGINE_VARIABLE) or configured
    return engine == DEFAULT_ANDROID_ENGINE or has_google_only_flows()


def has_google_only_flows() -> bool:
    """Whether run-maestro.sh sends a flow to Google's emulator on every engine. A flow file that
    nobody can read counts as one, so that the lock is held."""
    flows = [path for path in FLOW_FOLDER.rglob("*") if path.suffix in {".yaml", ".yml"}]
    if not flows or not FLOW_TAGS_SCRIPT.is_file():
        return False
    command = [sys.executable, FLOW_TAGS_SCRIPT, *flows, "--", "--include-tags", GOOGLE_ONLY_TAG]
    return run_process(command, capture_output=True, check=False).returncode != NO_FLOW_EXIT


def without_android_steps(
    rules: list[AnyRule], settings: dict, environment: Mapping[str, str]
) -> list[AnyRule]:
    """The rules. When no emulator runs, the emulator resources leave out the Android steps."""
    if uses_local_emulators(settings, environment):
        return rules
    return [
        replace(rule, members=rule.members - EMULATOR_STEPS)
        if rule.name in EMULATOR_RESOURCES
        else rule
        for rule in rules
    ]


def steps_with_emulators(steps: list[Step], settings: dict) -> frozenset[str]:
    members = set(local_emulator_steps(settings))
    for rule in resource_map(settings):
        if rule.name == EMULATOR_RESOURCE:
            members |= rule.members
    return frozenset(step.name for step in steps if {step.name, step.lane} & members)


def emulator_settings_line(environment: Mapping[str, str], steps: frozenset[str]) -> str:
    """Names the settings that reach only the emulator steps, or nothing when none is set."""
    names = sorted(EMULATOR_VARIABLES & environment.keys())
    if not names:
        return ""
    receivers = f"only {', '.join(sorted(steps))} get" if steps else "no step gets"
    return f"emulator settings: {receivers} {', '.join(names)} (quality.emulator_steps)"


def emulator_span(
    steps: list[Step],
    settings: dict,
    environment: dict[str, str],
    command: list[str],
    log_directory: Path,
) -> EmulatorSpan | None:
    """The hold on the emulator host lock for the steps that may use local emulators."""
    lock = EmulatorHostLock.from_environment(environment)
    if lock is None:
        return None
    needed = steps_with_emulators(steps, settings)
    if not uses_local_emulators(settings, environment):
        needed -= EMULATOR_STEPS
    if not needed:
        return None
    stop = (*command, STOP_STEP) if EMULATOR_STEPS & {step.name for step in steps} else ()
    teardown = Teardown(lock.project, log_directory / TEARDOWN_LOG, stop)

    def start_keeper(descriptor: int, slots: list[int]) -> Keeper:
        return Keeper((descriptor, *slots), teardown, environment)

    return EmulatorSpan(lock, needed, start_keeper)


def waits_for_settings(settings: dict) -> dict[str, tuple[str, ...]]:
    configured = settings.get("quality", {}).get("waits_for", {})
    return {**DEFAULT_WAITS_FOR, **{name: tuple(members) for name, members in configured.items()}}


def step_waits(
    steps: list[Step], waits_for: dict[str, tuple[str, ...]]
) -> dict[str, tuple[str, ...]]:
    """Map each step to the steps of other lanes it starts after, whether they pass or not."""
    waits = {}
    for step in steps:
        members = set(waits_for.get(step.name, ()))
        waited = tuple(
            other.name
            for other in steps
            if other.lane != step.lane and {other.name, other.lane} & members
        )
        if waited:
            waits[step.name] = waited
    return waits


def predecessors(steps: list[Step], waits: dict[str, tuple[str, ...]]) -> dict[str, list[str]]:
    """Map each step to the steps that must end before it starts: lane order, after and waits."""
    before: dict[str, list[str]] = {}
    last_in_lane: dict[str, str] = {}
    for step in steps:
        before[step.name] = [*step.after, *waits.get(step.name, ())]
        if step.lane in last_in_lane:
            before[step.name].append(last_in_lane[step.lane])
        last_in_lane[step.lane] = step.name
    return before


def runs_after(start: str, target: str, before: dict[str, list[str]]) -> bool:
    seen: set[str] = set()
    pending = [start]
    while pending:
        name = pending.pop()
        if name == target:
            return True
        if name not in seen:
            seen.add(name)
            pending.extend(before.get(name, ()))
    return False


def waits_for_error(steps: list[Step], settings: dict) -> str | None:
    configured = settings.get("quality", {}).get("waits_for", {})
    by_name = {step.name: step for step in steps}
    lanes = {step.lane for step in steps}
    for name, members in configured.items():
        if by_name.get(name) is None or by_name[name].lane == FAST_LANE:
            return f"gate: quality.waits_for names {name}, which is no step outside the fast lane"
        unknown = ", ".join(sorted(set(members) - by_name.keys() - lanes))
        if unknown:
            return f"gate: quality.waits_for.{name} names unknown lanes or steps: {unknown}"
    waits = step_waits(steps, waits_for_settings(settings))
    before = predecessors(steps, waits)
    for name, waited in waits.items():
        cycle = next((other for other in waited if runs_after(other, name, before)), None)
        if cycle:
            return f"gate: {name} waits for {cycle}, which runs after {name}"
    return None


def capacity_error(environment: dict[str, str]) -> str | None:
    try:
        parse_capacities(environment.get(CAPACITY_ENV, ""))
    except ValueError as error:
        return f"gate: {error}"
    return None


def budget_minutes(settings: dict, mode: str) -> int:
    configured = settings.get("quality", {}).get("gate_budget_minutes", {})
    return int(configured.get(mode, DEFAULT_BUDGET_MINUTES[mode]))


class Runner:
    def __init__(
        self,
        planned: list[PlannedStep],
        context: RunContext,
        *,
        budget: CoreBudget | None = None,
        light: frozenset[str] = frozenset(),
        sharing: HostSharing | None = None,
    ):
        self.planned = planned
        self.context = context
        self.cached = context.cached.passes
        running = [item for item in planned if item.step.name not in self.cached]
        sharing = sharing or HostSharing()
        self.locks = sharing.locks
        self.resources = sharing.resources
        self.waits = sharing.waits
        self.sampler = sharing.sampler
        self.leases = sharing.leases
        self.counted_by = sharing.counted_by
        self.admission = sharing.admission
        self.span = sharing.emulator_span
        self.queued: dict[str, int] = {}
        self.records = {
            item.step.name: StepRecord(item.step.name, item.step.lane) for item in planned
        }
        self.asked: dict[str, float] = {}
        self.fast_done = threading.Event()
        self.fast_passed = True
        if FAST_LANE not in {item.step.lane for item in planned}:
            self.fast_done.set()
        self.budget = budget or CoreBudget(
            int(context.environment.get("BAUKIT_GATE_WORKERS", "1")), None, 0, EmulatorReserve(1)
        )
        self.light = light
        self.open_lanes = set(heavy_lanes(running, light))
        self.command = context.command
        self.log_directory = context.log_directory
        self.environment = context.environment
        self.names = {item.step.name for item in planned}
        self.done = {item.step.name: threading.Event() for item in planned}
        self.status: dict[str, str] = {}
        self.launched: set[str] = set()
        self.boots_outside_span: set[str] = set()
        self.failed_teardowns: list[str] = []
        self.cancelled = threading.Event()
        self.processes: dict[str, subprocess.Popen] = {}
        self.killed: set[str] = set()
        self.timings: dict[str, int] = {}
        self.lane_seconds: dict[str, int] = {}
        self.lock = threading.Lock()
        self.timings_file = context.log_directory / "timings.txt"
        self.history_file = context.log_directory / "step-seconds.txt"
        self.history = read_histories(self.history_file, context.shared_history)
        self.expected = {
            name: median_seconds(runs) for name, runs in self.history.items() if name in self.names
        }
        self.memory_running: dict[str, tuple[int, float]] = {}
        self.pending = {item.step.name for item in running if not is_light(item.step, light)}
        self.emulators_waiting = {
            item.step.name for item in running if item.step.name in self.budget.emulator_steps
        }
        self.emulators_running = 0
        self.minimums_waiting = {
            item.step.name
            for item in running
            if item.step.name in self.budget.minimums and not is_light(item.step, light)
        }
        self.started = time.monotonic()
        self.started_at = time.time()
        self.update_reserve()

    @functools.cached_property
    def before(self) -> dict[str, list[str]]:
        return predecessors([item.step for item in self.planned], self.waits)

    def lanes(self) -> dict[str, list[Step]]:
        lanes: dict[str, list[Step]] = {}
        for item in self.planned:
            lanes.setdefault(item.step.lane, []).append(item.step)
        return lanes

    def lanes_longest_first(self) -> list[tuple[str, list[Step]]]:
        """Lanes by their longest expected heavy step, lane order among equals."""

        def longest(item: tuple[str, list[Step]]) -> int:
            heavy = [s for s in item[1] if not is_light(s, self.light)]
            return max((self.expected.get(s.name, 0) for s in heavy), default=0)

        return sorted(self.lanes().items(), key=lambda item: -longest(item))

    def record(self, name: str, seconds: int, status: str, *, history: bool = True) -> None:
        with self.lock:
            self.timings[name] = seconds
            self.status[name] = status
            self.records[name].seconds = seconds
            self.records[name].status = status
            with self.timings_file.open("a") as output:
                output.write(f"{name} {seconds}\n")
            if status == PASSED and history:
                self.save_history(name, seconds)
            self.emulators_waiting.discard(name)
            self.minimums_waiting.discard(name)
            self.update_reserve()
        self.done[name].set()

    def step_ready(self, name: str) -> bool:
        step = next(item.step for item in self.planned if item.step.name == name)
        return (
            name not in self.status
            and not (self.span and name in self.span.waiting)
            and all(
                self.status.get(dependency) in ENDED_WELL
                for dependency in step.after
                if dependency in self.names
            )
            and all(
                waited in self.status or self.is_away(waited) for waited in self.waits.get(name, ())
            )
        )

    def is_away(self, name: str) -> bool:
        """Whether other hosts run the step, which then takes nothing from this one."""
        return bool(claimed_hosts(self.log_directory, name))

    def update_reserve(self) -> None:
        """Hold the cores of the emulator steps and of the steps with a minimum that are ready or
        start soon, before the steps that waited on the same dependencies drain the pool."""
        emulators = {name for name in self.emulators_waiting if self.needs_hold(name)}
        waiting = bool(emulators) and self.emulators_running == 0
        self.budget.reserve(
            self.budget.emulator_cores if waiting else 0,
            asked=bool(emulators & self.budget.asked),
        )
        minimums = {
            name: self.budget.minimums[name]
            for name in self.minimums_waiting
            if self.needs_hold(name)
        }
        self.budget.hold_for_minimums(
            sum(minimums.values()),
            sum(cores for name, cores in minimums.items() if name in self.budget.asked),
        )

    def needs_hold(self, name: str) -> bool:
        return self.step_ready(name) or self.starts_soon(name)

    def starts_soon(self, name: str) -> bool:
        """Whether only short steps are left before the step. A light step without history counts
        as short."""
        if (self.span and name in self.span.waiting) or not self.can_run(name):
            return False
        lightly = {item.step.name: 0 for item in self.planned if is_light(item.step, self.light)}
        done = self.status.keys() | self.cached.keys()
        seconds = seconds_before(name, self.before, lightly | self.expected, done)
        return seconds is not None and seconds <= SHORT_STEP_SECONDS

    def ask_for_cores(self, name: str) -> None:
        """Take the cores held for the step back from the steps that may borrow them."""
        with self.lock:
            self.budget.asked.add(name)
            self.update_reserve()

    def save_history(self, name: str, seconds: int) -> None:
        earlier = self.history.get(name, [])
        add_run(self.history, name, seconds)
        write_history(self.history_file, self.history)
        shared_file = self.context.shared_history
        if shared_file is None:
            return
        shared = read_history(shared_file)
        shared.setdefault(name, earlier)
        add_run(shared, name, seconds)
        with contextlib.suppress(OSError):
            shared_file.parent.mkdir(parents=True, exist_ok=True)
            write_history(shared_file, shared)

    def wait_until_quiet(self, name: str) -> bool:
        """Wait for a step to end or to run elsewhere; False once the gate is cancelled first."""
        while not self.is_away(name):
            if self.done[name].wait(CANCEL_POLL_SECONDS):
                return True
            if self.cancelled.is_set():
                return False
        with self.lock:
            self.update_reserve()
        return True

    def wait_done(self, name: str) -> bool:
        """Wait for a step to end; False once the gate is cancelled first."""
        while not self.done[name].wait(CANCEL_POLL_SECONDS):
            if self.cancelled.is_set():
                return False
        return True

    def blocked_by(self, step: Step) -> str | None:
        for dependency in step.after:
            if dependency not in self.names:
                continue
            if not self.wait_done(dependency):
                return INTERRUPTED
            if self.status[dependency] not in ENDED_WELL:
                return dependency
        return None

    def wait_for_quiet(self, lane: str, step: Step) -> None:
        busy = [name for name in self.waits.get(step.name, ()) if not self.done[name].is_set()]
        if not busy:
            return
        print(f"gate: [{lane}] {step.name} waits for {', '.join(busy)} to finish", flush=True)
        started = time.monotonic()
        for name in busy:
            if not self.wait_until_quiet(name):
                return
        print(
            f"gate: [{lane}] {step.name} stopped waiting after "
            f"{round(time.monotonic() - started)} s",
            flush=True,
        )

    def step_resources(self, step: Step) -> list[Need]:
        if self.locks is None:
            return []
        return resources_for({step.name, step.lane}, self.resources)

    def skip_after_fast_failure(self, lane: str, step: Step) -> bool:
        if lane == FAST_LANE or not self.step_resources(step):
            return False
        while not self.fast_done.wait(CANCEL_POLL_SECONDS):
            if self.cancelled.is_set():
                return False
        if self.fast_passed:
            return False
        print(f"gate: [{lane}] {step.name} {FAST_LANE_FAILED}", flush=True)
        self.status[step.name] = FAST_LANE_FAILED
        self.done[step.name].set()
        return True

    def run_lane(self, lane: str, steps: list[Step]) -> None:
        log = self.log_directory / f"{lane}.log"
        started = time.monotonic()
        failed = False
        try:
            failed = self.run_steps(lane, steps, log)
        finally:
            if lane == FAST_LANE:
                self.fast_passed = not failed
                self.fast_done.set()
        with self.lock:
            self.open_lanes.discard(lane)
        self.lane_seconds[lane] = round(time.monotonic() - started)

    def pass_from_cache(self, lane: str, step: Step) -> None:
        detail = self.cached[step.name].describe(time.time())
        print(f"gate: [{lane}] {step.name} cached ({detail})", flush=True)
        with self.lock:
            self.status[step.name] = PASSED
            self.records[step.name].cached = True
            self.records[step.name].counts = self.cached[step.name].counts
            self.records[step.name].status = PASSED
        self.done[step.name].set()

    def remember_pass(self, step: Step, seconds: int, log: Path) -> None:
        if (self.log_directory / f"{step.name}{NO_STORE_SUFFIX}").exists():
            print(f"gate: {step.name} pass not stored, the step asked for that", flush=True)
            return
        record = self.records[step.name]
        if self.context.cached.cache is not None and self.context.cached.cache.store(
            step.name, seconds, log, record.counts, tuple(record.hosts)
        ):
            print(f"gate: {step.name} pass stored in the result cache", flush=True)

    def run_steps(self, lane: str, steps: list[Step], log: Path) -> bool:
        failed = False
        for step in steps:
            if step.name in self.cached:
                self.pass_from_cache(lane, step)
                continue
            if self.cancelled.is_set():
                self.status[step.name] = INTERRUPTED
                self.done[step.name].set()
                failed = True
                continue
            if failed:
                self.status[step.name] = NOT_RUN
                self.done[step.name].set()
                continue
            if self.skip_after_fast_failure(lane, step):
                failed = True
                continue
            dependency = self.blocked_by(step)
            if dependency == INTERRUPTED:
                self.status[step.name] = INTERRUPTED
                self.done[step.name].set()
                failed = True
                continue
            if dependency is not None:
                print(
                    f"gate: [{lane}] {step.name} not run because {dependency} did not pass",
                    flush=True,
                )
                self.status[step.name] = f"blocked by {dependency}"
                self.done[step.name].set()
                failed = True
                continue
            self.wait_for_quiet(lane, step)
            failed = not self.run_step(lane, step, log)
        return failed

    def step_share(self, step: Step) -> int:
        lanes = len(self.open_lanes)
        seconds = self.expected.get(step.name, 0)
        cap = self.budget.maximums.get(step.name)
        if seconds == 0 or step.name not in self.pending:
            self.pending.discard(step.name)
            return self.budget.capped(step.name, self.budget.share(lanes))
        mean = sum(self.expected.values()) // len(self.expected)
        total = sum(self.expected.get(name, mean) for name in self.pending)
        self.pending.discard(step.name)
        return self.budget.weighted_share(lanes, seconds, total, cap)

    def priority(self, step: Step) -> Priority:
        seconds = remaining_seconds(step.name, self.before, self.expected)
        return Priority(seconds, list(self.lanes()).index(step.lane))

    def host_question(self, step: Step) -> HostQuestion:
        """Asks the hosts of a preferred remote step again while it waits for cores here."""
        remote = self.context.remote
        asks = (
            remote.prefer
            and remote.gate is not None
            and step.name in remote.steps
            and step.name not in self.budget.emulator_steps
            and not is_light(step, self.light)
        )
        if not asks:
            return NoQuestion()
        request = request_file(self.log_directory, step.name)
        return host_question(request, self.budget.wake, self.environment)

    def cores_for(self, step: Step, left: Callable[[], bool] = never) -> tuple[int, bool]:
        """Return the step's cores, its cost included, and whether they came out of the
        shared budget."""
        with self.lock:
            share = self.step_share(step)
        if is_light(step, self.light):
            return share, False
        extra = self.context.costs.get(step.name, StepCost()).cores
        priority = replace(self.priority(step), left=left)
        if step.name in self.budget.emulator_steps:
            reserve = self.budget.emulator_cores
            self.ask_for_cores(step.name)
            cores = self.budget.acquire(
                self.budget.capped(step.name, max(share, reserve)),
                reserve,
                debt=extra,
                holds=Holds.NONE,
                priority=priority,
            )
            with self.lock:
                self.emulators_waiting.discard(step.name)
                self.emulators_running += 1
                self.update_reserve()
            return cores, True
        minimum = self.budget.minimums.get(step.name)
        if minimum is not None:
            return self.minimum_cores(step, max(share, minimum), extra, priority), True
        least = 1
        if step.name in BROWSER_STEPS:
            least = self.budget.capped(step.name, CORES_PER_BROWSER_WORKER)
        cores = self.budget.acquire(
            max(share, least),
            least,
            debt=extra,
            priority=priority,
            holds=Holds.ASKED if is_short(step.name, self.expected) else Holds.ALL,
        )
        return cores, True

    def workers(self, step: Step, cores: int) -> int:
        """The cores left for the step's own workers once its external work is charged."""
        return max(1, cores - self.context.costs.get(step.name, StepCost()).cores)

    def minimum_cores(self, step: Step, want: int, debt: int, priority: Priority) -> int:
        self.ask_for_cores(step.name)
        cores = self.budget.acquire(
            want,
            self.budget.minimums[step.name],
            debt=debt,
            holds=Holds.ASKED_RESERVE if is_short(step.name, self.expected) else Holds.RESERVE,
            priority=priority,
        )
        if cores or not priority.left():
            with self.lock:
                self.minimums_waiting.discard(step.name)
                self.update_reserve()
        return cores

    def release_cores(self, step: Step, cores: int) -> None:
        debt = self.context.costs.get(step.name, StepCost()).cores if cores else 0
        if step.name in self.budget.emulator_steps:
            with self.lock:
                self.emulators_running -= 1
                self.update_reserve()
        self.budget.release(cores, debt)

    def grant_detail(self, asked: float) -> str:
        now = time.monotonic()
        kind = "pool cores" if self.budget.pool is not None else "cores"
        return (
            f"at +{round(now - self.started)} s after waiting {round(now - asked)} s, "
            f"{self.budget.available()} of {self.budget.cores} {kind} free"
        )

    def step_counted(self, step: Step) -> list[CountedRule]:
        if self.leases is None or is_light(step, self.light):
            return []
        return self.counted_by(step)

    def reserved_memory(self, step: Step) -> int:
        with self.lock:
            return self.context.costs.get(step.name, StepCost()).memory_kib + ramping_memory(
                self.memory_running.values(), time.monotonic()
            )

    def admit(self, lane: str, step: Step) -> float:
        if self.admission is None or is_light(step, self.light):
            return 0

        def announce(reasons: list[str]) -> None:
            print(
                f"gate: [{lane}] {step.name} waits for the host: {', '.join(reasons)}", flush=True
            )

        admitted = self.admission.admit(announce, self.reserved_memory(step), step.name)
        if admitted.forced:
            print(
                f"gate: [{lane}] {step.name} starts after {admitted.waited:.0f} s, past the "
                f"maximum admission wait, although the host is over its limits: {admitted.forced}",
                flush=True,
            )
        elif admitted.waited >= 1:
            print(f"gate: [{lane}] {step.name} admitted after {admitted.waited:.0f} s", flush=True)
        return admitted.waited

    def run_step(self, lane: str, step: Step, log: Path) -> bool:
        self.asked[step.name] = time.monotonic()
        try:
            return self.run_somewhere(lane, step, log)
        except LockBusyError as error:
            print(f"gate: [{lane}] {step.name} failed: {error}", flush=True)
            waited = round(time.monotonic() - self.asked[step.name])
            self.record(step.name, waited, "failed without a lock")
            return False

    def run_somewhere(self, lane: str, step: Step, log: Path) -> bool:
        while True:
            passed = self.run_elsewhere(lane, step, log)
            if passed is not None:
                return passed
            self.context.slot_returns.stays_here(step.name)
            passed = self.run_here(lane, step, log)
            if passed is not None:
                return passed
            with self.lock:
                self.pending.add(step.name)
            print(f"gate: [{lane}] {step.name} waits for cores, and a host is free", flush=True)

    def run_here(self, lane: str, step: Step, log: Path) -> bool | None:
        """Run the step on this host; None when it left while it waited for cores."""
        if self.span is None or step.name not in self.span.steps:
            self.boots_outside_span.update({step.name} & TEARDOWNS.keys())
            return self.run_admitted(lane, step, log, [])
        if self.leases_devices(step):
            self.boots_outside_span.update({step.name} & TEARDOWNS.keys())
            request = self.log_directory / f"{step.name}{HOST_LOCK_REQUEST_SUFFIX}"
            request.unlink(missing_ok=True)
            self.span.modes[step.name] = str(request.resolve())
            passed = self.run_admitted(lane, step, log, [])
            if passed is not None:
                return passed
            print(f"gate: [{lane}] {step.name} runs again on local emulators", flush=True)
            return self.run_with_emulators(lane, step, log, HOST_LOCK_FALLBACK)
        return self.run_with_emulators(lane, step, log, HOST_LOCK_HELD)

    def leases_devices(self, step: Step) -> bool:
        """Whether the step gets devices from a broker, unless an earlier one fell back."""
        broker = bool(self.environment.get(DEVICE_BROKER_VARIABLE))
        return broker and step.name in EMULATOR_STEPS and not self.span.is_open()

    def run_with_emulators(self, lane: str, step: Step, log: Path, mode: str) -> bool:
        wait = self.enter_span(lane, step)
        if wait is None:
            return False
        if self.span.keeper_of(step.name) is None:
            self.span.modes.pop(step.name, None)
            return bool(self.run_admitted(lane, step, log, [wait]))
        self.boots_outside_span.discard(step.name)
        self.span.modes[step.name] = mode
        try:
            return bool(self.run_admitted(lane, step, log, [wait]))
        finally:
            self.span.leave(step.name)
            self.end_unused_span()

    def joins_span(self, name: str, starter: str, last: str) -> bool:
        """Whether the step runs on the emulators between the span's first and last step."""
        if name != last and last in self.before and runs_after(name, last, self.before):
            return False
        return runs_after(last, name, self.before) or runs_after(name, starter, self.before)

    def enter_span(self, lane: str, step: Step) -> LockWait | None:
        """Wait for the emulator host lock and its slots while holding nothing.

        None when that ended without them. A step that uses the emulators this project keeps from
        outside the gate returns without joining the span.
        """
        last, _ = TEARDOWNS.get(step.name, (step.name, ""))
        started = time.monotonic()
        wait = HolderWait(self.span.lock.wait_seconds)
        replaced: dict[str, str] = {}
        try:
            while (entry := self.try_span(step, last)) is not SpanEntry.ENTERED:
                waited = round(time.monotonic() - started)
                if self.span.failure:
                    self.record(step.name, waited, "failed: earlier emulators did not stop")
                    return None
                if self.cancelled.is_set():
                    self.record(step.name, waited, INTERRUPTED)
                    return None
                holder = self.span.lock.holder() if entry is SpanEntry.HOST else {}
                if holder and self.span.lock.held_by_own_session():
                    if self.uses_own_session(step):
                        print(
                            f"gate: [{lane}] {step.name} uses the emulators that this project "
                            "started outside the gate",
                            flush=True,
                        )
                        break
                    if step.name in TEARDOWNS and holder != replaced:
                        replaced = holder
                        teardown = TEARDOWNS[step.name][1]
                        self.run_teardown(
                            step.name,
                            teardown,
                            "found emulators of this project",
                            self.cancelled.is_set,
                        )
                        continue
                if entry is SpanEntry.HOST and wait.outlasts(holder):
                    self.fail_span_wait(lane, step, holder, waited)
                    return None
                reason = self.span_wait_reason(entry, holder, step, last)
                if wait.is_news(reason):
                    print(f"gate: [{lane}] {step.name} waits for {reason}", flush=True)
                self.reserve_without(step)
                time.sleep(CANCEL_POLL_SECONDS)
        finally:
            with self.lock:
                if step.name in self.span.waiting:
                    self.span.waiting.discard(step.name)
                    self.update_reserve()
        return LockWait(EMULATOR_HOST, round(time.monotonic() - started))

    def try_span(self, step: Step, last: str) -> SpanEntry:
        return self.span.enter(
            step.name,
            last,
            lambda starter, end: self.joins_span(step.name, starter, end),
            lambda: self.leases.try_take_each(self.span_rules(step, last)) if self.leases else {},
        )

    def reserve_without(self, step: Step) -> None:
        """Keep no cores free for a step that waits for other projects."""
        with self.lock:
            if step.name not in self.span.waiting:
                self.span.waiting.add(step.name)
                self.update_reserve()

    def span_rules(self, step: Step, last: str) -> list[CountedRule]:
        """The counted resources of every step that can still run before the span ends: the ones
        its last step waits for, and the ones that can join it. A step that runs already has its
        own slot."""
        rules = {
            rule.name: rule
            for item in self.planned
            if item.step.name == step.name
            or (
                not self.has_begun(item.step.name)
                and self.runs_in_span(item.step.name, step.name, last)
            )
            for rule in self.step_counted(item.step)
        }
        return [rules[name] for name in sorted(rules)]

    def runs_in_span(self, name: str, starter: str, last: str) -> bool:
        joins = name in self.span.steps and self.joins_span(name, starter, last)
        return joins or runs_after(last, name, self.before)

    def has_begun(self, name: str) -> bool:
        return name in self.launched or name in self.status or name in self.cached

    def span_wait_reason(
        self, entry: SpanEntry, holder: dict[str, str], step: Step, last: str
    ) -> str:
        if entry is SpanEntry.OWN_STEPS:
            return f"the emulators that this gate keeps until {self.span.last} ends"
        if entry is SpanEntry.SLOTS:
            needed = ", ".join(rule.name for rule in self.span_rules(step, last))
            return f"a free slot of {needed}"
        return f"the Android emulators of {describe_holder(holder)}"

    def fail_span_wait(self, lane: str, step: Step, holder: dict[str, str], waited: int) -> None:
        limit = self.span.lock.wait_seconds
        print(
            f"gate: [{lane}] {step.name} failed: the Android emulators of "
            f"{describe_holder(holder)} still hold {self.span.lock.path} after "
            f"{limit:g} s; run '{MANUAL_STOP}' there or raise {EMULATOR_HOST_WAIT_ENV}",
            flush=True,
        )
        self.record(step.name, waited, "failed waiting for the emulator host lock")

    def uses_own_session(self, step: Step) -> bool:
        """Whether the step runs on emulators from outside the gate, because no step of this gate
        is going to replace them before."""
        return step.name not in TEARDOWNS and all(
            starter not in self.names
            or starter in self.status
            or starter in self.cached
            or runs_after(starter, step.name, self.before)
            for starter in TEARDOWNS
        )

    @functools.cached_property
    def previous_in_lane(self) -> dict[str, str]:
        return {
            later.name: earlier.name
            for steps in self.lanes().values()
            for earlier, later in itertools.pairwise(steps)
        }

    @functools.cached_property
    def after(self) -> dict[str, tuple[str, ...]]:
        return {
            item.step.name: tuple(name for name in item.step.after if name in self.names)
            for item in self.planned
        }

    def can_run(self, name: str) -> bool:
        """Whether the step runs now or later, unless a step it needs fails until then."""
        if name in self.cached or name in self.status:
            return False
        seen: set[str] = set()
        pending = [name]
        while pending:
            current = pending.pop()
            if current in seen:
                continue
            seen.add(current)
            if current in self.previous_in_lane:
                pending.append(self.previous_in_lane[current])
            if current in self.cached:
                continue
            if self.status.get(current, PASSED) not in ENDED_WELL:
                return False
            pending.extend(self.after[current])
        return True

    def end_unused_span(self) -> None:
        """Close the span that no step of this gate is going to use anymore."""
        if self.span is None or not self.span.is_open():
            return
        starter, last = self.span.starter, self.span.last
        over = last in self.status or self.status.get(starter, PASSED) not in ENDED_WELL
        if over or not any(
            self.can_run(name) and self.joins_span(name, starter, last) for name in self.span.steps
        ):
            self.span.close(self.span.end(starter), self.interrupts.again)

    def run_admitted(self, lane: str, step: Step, log: Path, waits: list) -> bool | None:
        """Run the step under its slot, locks and cores; None when it asked for the emulator
        host lock instead, or when another host got free before its cores."""
        self.records[step.name].admission_wait_s = round(self.admit(lane, step))
        counted = self.step_counted(step)
        if self.leases is None or not counted:
            return self.run_locked_step(lane, step, log, waits)
        try:
            with self.leases.hold(counted, self.span_loans(step), self.cancelled.is_set) as leases:
                return self.run_locked_step(lane, step, log, [*waits, *leases])
        except SlotWaitError as error:
            print(f"gate: [{lane}] {step.name} failed: {error}", flush=True)
            waited = round(time.monotonic() - self.asked[step.name])
            interrupted = self.cancelled.is_set()
            self.record(step.name, waited, INTERRUPTED if interrupted else "failed without a slot")
            return False

    def span_loans(self, step: Step) -> Loans | None:
        """Let the span's steps use its slot. A step that the end of the span waits for borrows it
        when no other slot is free, because holders of the others may wait for that end."""
        if self.span is None:
            return None
        joined = self.span.keeper_of(step.name) is not None

        def borrow(resource: str, stack: contextlib.ExitStack) -> Path | None:
            if not joined and not runs_after(self.span.last, step.name, self.before):
                return None
            return self.span.borrow(resource, stack)

        return Loans(borrow, preferred=joined)

    def run_elsewhere(self, lane: str, step: Step, log: Path) -> bool | None:
        """Run the step on other hosts when preferred or while this one is busy."""
        remote = self.context.remote
        if remote.gate is None or step.name not in remote.steps:
            return None
        if remote.prefer:
            reason = f"{SWITCH_VARIABLE}={SWITCH_PREFER}"
        else:
            if self.admission is None:
                return None
            busy, _ = self.admission.pressure(self.reserved_memory(step))
            if not busy:
                return None
            reason = ", ".join(busy)
        print(f"gate: [{lane}] {step.name} leaves this host: {reason}", flush=True)
        request = request_file(self.log_directory, step.name)
        write_request(
            remote, remote.gate, step.name, self.environment_of(step, self.environment), request
        )
        with self.lock:
            held = step.name in self.minimums_waiting
            self.minimums_waiting.discard(step.name)
            self.update_reserve()
        started = time.monotonic()
        started_at = time.time()
        command = [sys.executable, str(REMOTE_RUNNER), "run", str(request)]
        self.context.slot_returns.goes_to_a_host(step.name)
        returncode = self.run_step_process(step, self.environment, log, "another host", command)
        seconds = round(time.monotonic() - started)
        if returncode == NO_HOST_EXIT:
            with self.lock:
                if held:
                    self.minimums_waiting.add(step.name)
                self.update_reserve()
            print(f"gate: [{lane}] {step.name} runs here, no other host takes it", flush=True)
            return None
        record = self.records[step.name]
        record.hosts = claimed_hosts(self.log_directory, step.name)
        record.rerun_jobs = rerun_jobs(self.log_directory, step.name)
        record.started_at, record.ended_at = round(started_at, 3), round(time.time(), 3)
        return self.finish_step(lane, step, log, returncode, seconds)

    def run_locked_step(self, lane: str, step: Step, log: Path, leases: list) -> bool | None:
        resources = self.step_resources(step)
        if self.locks is None or not resources:
            return self.run_held_step(lane, step, log, leases)
        with self.locks.hold(resources) as waits:
            return self.run_held_step(lane, step, log, [*leases, *waits])

    def environment_of(self, step: Step, environment: Mapping[str, str]) -> dict[str, str]:
        return step_environment(environment, emulators=step.name in self.context.emulator_steps)

    def run_held_step(self, lane: str, step: Step, log: Path, waits: list) -> bool | None:
        asked = time.monotonic()
        with self.host_question(step) as question:
            cores, drawn = self.cores_for(step, question.host_is_free)
        if not cores and question.host_is_free() and not self.cancelled.is_set():
            return None
        environment = self.environment_of(step, held_environment(self.environment, waits))
        mode = self.span.modes.get(step.name) if self.span else None
        if mode is not None:
            environment[EMULATOR_HOST_ENV] = mode
        worker_environment(
            environment,
            self.workers(step, cores),
            self.context.worker_caps,
            self.context.nextest_threads,
        )
        if self.context.jobserver_jobs:
            environment[JOBSERVER_JOBS_VARIABLE] = str(self.context.jobserver_jobs)
        self.note_grant(step, cores, waits, environment)
        emulator_grant_environment(environment, step.name in self.budget.emulator_steps, cores)
        print(
            f"gate: [{lane}] {step.name} started with {cores} "
            f"{'cores' if drawn else 'cores, light'}, "
            f"{describe_waits(waits) + ', ' if waits else ''}"
            f"{self.grant_detail(asked)}",
            flush=True,
        )
        started = time.monotonic()
        started_at = time.time()
        self.records[step.name].started_at = round(started_at, 3)
        memory = self.context.costs.get(step.name, StepCost()).memory_kib
        with self.lock:
            if memory and drawn:
                self.memory_running[step.name] = (memory, time.monotonic())
        try:
            returncode = self.run_step_process(
                step, environment, log, f"{cores} cores", [*self.command, step.name]
            )
        finally:
            with self.lock:
                self.memory_running.pop(step.name, None)
            if drawn:
                self.release_cores(step, cores)
            self.records[step.name].ended_at = round(time.time(), 3)
        if mode is not None and Path(mode).is_absolute() and Path(mode).exists():
            return None
        seconds = round(time.monotonic() - started)
        return self.finish_step(lane, step, log, returncode, seconds)

    def finish_step(
        self, lane: str, step: Step, log: Path, returncode: int | None, seconds: int
    ) -> bool:
        """Record how the step's process ended and report it."""
        record = self.records[step.name]
        record.exit_code = returncode
        if returncode is None:
            self.record(step.name, seconds, INTERRUPTED)
            return False
        passed = returncode == 0
        status = PASSED if passed else f"failed with exit {returncode}"
        if passed:
            record.counts = read_counts(self.log_directory, step.name)
            if record.counts is not None and record.counts.untested is not None:
                status = NOT_TESTED
        self.record(step.name, seconds, status, history=not record.hosts)
        where = f" on {', '.join(record.hosts)}" if record.hosts else ""
        if status == NOT_TESTED:
            print(
                f"gate: [{lane}] {step.name} {record.counts.describe()}{where}, after {seconds} s",
                flush=True,
            )
            return True
        if passed:
            counted = f"; {record.counts.describe()}" if record.counts else ""
            print(f"gate: [{lane}] {step.name} passed{where} in {seconds} s{counted}", flush=True)
            self.remember_pass(step, seconds, log)
            return True
        detail = "" if record.hosts else self.host_detail(step, record.started_at or 0)
        print(
            f"gate: [{lane}] {step.name} failed{where} with exit {returncode} "
            f"in {seconds} s; log {log}{detail}",
            flush=True,
        )
        tail = log.read_text(errors="replace").splitlines()[-FAILURE_TAIL_LINES:]
        print("\n".join(f"  {line}" for line in tail), flush=True)
        return False

    def note_grant(self, step: Step, cores: int, waits: list, environment: dict[str, str]) -> None:
        record = self.records[step.name]
        record.cores = cores
        record.lock_waits_s = {
            wait.resource: wait.seconds for wait in waits if isinstance(wait, LockWait)
        }
        record.lease_waits_s = {
            wait.resource: wait.seconds for wait in waits if isinstance(wait, Lease)
        }
        reports = self.log_directory / TEST_REPORT_DIRECTORY / step.name
        reports.mkdir(parents=True, exist_ok=True)
        environment[TEST_REPORT_VARIABLE] = str(reports.resolve())

    def run_step_process(
        self, step: Step, environment: dict[str, str], log: Path, where: str, command: list[str]
    ) -> int | None:
        """Run the step in its own process group; None when the gate was cancelled."""
        with log.open("a") as output:
            output.write(f"\n==> {step.name} ({where})\n")
            output.flush()
            read_end, write_end = os.pipe()
            try:
                prefixer = start_process(
                    [sys.executable, str(PREFIXER), "prefix", str(time.monotonic())],
                    stdin=read_end,
                    stdout=output,
                )
            finally:
                os.close(read_end)
            try:
                process = self.start_step_process(step, environment, write_end, command)
            finally:
                os.close(write_end)
            returncode = process.wait() if process is not None else None
            with contextlib.suppress(subprocess.TimeoutExpired):
                prefixer.wait(PREFIX_DRAIN_SECONDS)
        if process is None:
            return None
        with self.lock:
            del self.processes[step.name]
            if step.name in self.killed:
                return None
        keeper = self.keeper_of(step)
        if keeper is not None and returncode >= 0:
            keeper.step_ended(process.pid)
        return returncode

    def keeper_of(self, step: Step) -> Keeper | None:
        return self.span.keeper_of(step.name) if self.span else None

    def start_step_process(
        self, step: Step, environment: dict[str, str], output: int, command: list[str]
    ) -> subprocess.Popen | None:
        with self.lock:
            if self.cancelled.is_set():
                return None
            self.queued[step.name] = round(
                time.monotonic() - self.asked.get(step.name, time.monotonic())
            )
            self.records[step.name].queue_s = self.queued[step.name]
            keeper = self.keeper_of(step)
            process = start_process(
                keeper.step_command(command) if keeper else command,
                stdin=keeper.inbox if keeper else None,
                stdout=output,
                stderr=subprocess.STDOUT,
                env={**environment, **(keeper.step_environment() if keeper else {})},
                start_new_session=True,
            )
            self.processes[step.name] = process
            self.launched.add(step.name)
        return process

    @functools.cached_property
    def interrupts(self) -> Interrupts:
        return Interrupts()

    def cancel(self, grace: float) -> None:
        """Stop starting steps, then end every running step's process tree."""
        with self.lock:
            self.cancelled.set()
            running = dict(self.processes)
            self.killed.update(running)
        self.budget.cancel()
        end_process_trees(
            [process.pid for process in running.values()], grace, self.interrupts.again
        )

    def tear_down(self) -> None:
        """Stop the emulators that no span covers: leased ones, or those of a gate in a gate."""
        while self.boots_outside_span:
            starter = self.boots_outside_span.pop()
            teardown = TEARDOWNS[starter][1]
            if starter in self.launched and not self.run_teardown(
                starter, teardown, "ran", self.interrupts.again
            ):
                self.failed_teardowns.append(f"{teardown} failed")

    def run_teardown(
        self, starter: str, teardown: str, reason: str, cut_short: Callable[[], bool]
    ) -> bool:
        log = self.log_directory / TEARDOWN_LOG
        print(f"gate: {starter} {reason}; running {teardown}", flush=True)

        def end(process: subprocess.Popen) -> None:
            end_process_trees([process.pid], 0)

        with log.open("a") as output:
            output.write(f"\n==> {teardown}\n")
            output.flush()
            with running_process(
                [*self.command, teardown],
                end,
                stdout=output,
                stderr=subprocess.STDOUT,
                env=self.environment,
                start_new_session=True,
            ) as process:
                while not cut_short():
                    if wait_for_end(process, time.monotonic() + CANCEL_POLL_SECONDS) is not None:
                        break
                else:
                    end(process)
        returncode = process.returncode
        if returncode != 0:
            print(f"gate: {teardown} failed with exit {returncode}; log {log}", flush=True)
        return returncode == 0

    def host_detail(self, step: Step, started_at: float) -> str:
        if self.sampler is None or is_light(step, self.light):
            return ""
        worst = self.sampler.worst_since(started_at)
        return f"; worst host sample {worst.describe()}" if worst else ""

    def run(self) -> list[str]:
        self.timings_file.write_text("")
        lanes = LaneThreads(self.run_lane)
        threads = [
            threading.Thread(target=lanes.run, args=(lane, steps), name=lane, daemon=True)
            for lane, steps in self.lanes_longest_first()
        ]
        try:
            for thread in threads:
                thread.start()
            while not lanes.over(len(threads), CANCEL_POLL_SECONDS):
                if self.interrupts.reader_lost:
                    raise KeyboardInterrupt
                self.end_unused_span()
                self.context.slot_returns.return_unused(self.can_run)
        except (KeyboardInterrupt, LaneDiedError) as error:
            reason = str(error) or "interrupted"
            print(f"gate: {reason}; stopping running steps", flush=True)
            self.cancel(interrupt_grace(self.environment))
            self.await_lanes(lanes)
            raise
        finally:
            self.tear_down()
            if self.span is not None:
                self.span.close(self.span.keeper, self.interrupts.again)
            if self.interrupts.again():
                left = f"; {self.span.failure}" if self.span and self.span.failure else ""
                print(f"gate: ended by a second signal{left}", flush=True)
        failures = list(self.failed_teardowns)
        if self.span is not None and self.span.failure:
            log = self.log_directory / TEARDOWN_LOG
            failures.append(f"Android emulators ({self.span.failure}; log {log})")
        for lane, steps in self.lanes().items():
            broken = [
                f"{step.name} {self.status.get(step.name, NOT_RUN)}"
                for step in steps
                if self.status.get(step.name) not in ENDED_WELL
            ]
            if broken:
                failures.append(f"{lane} ({'; '.join(broken)})")
        with self.timings_file.open("a") as output:
            for lane, seconds in self.lane_seconds.items():
                output.write(f"lane:{lane} {seconds}\n")
        return failures

    def await_lanes(self, lanes: LaneThreads) -> None:
        """Let the lanes record their steps. After another signal they get a moment only."""
        limits = ((LANE_END_SECONDS, self.interrupts.again), (LAST_GRACE_SECONDS, never))
        for seconds, cut_short in limits:
            deadline = time.monotonic() + seconds
            while lanes.running() and not cut_short():
                if time.monotonic() >= deadline:
                    return
                time.sleep(LANE_POLL_SECONDS)


def interrupt_grace(environment: dict[str, str]) -> float:
    try:
        return max(0.0, float(environment[INTERRUPT_GRACE_VARIABLE]))
    except (KeyError, ValueError):
        return INTERRUPT_GRACE_SECONDS


class LaneDiedError(Exception):
    """An error in the gate itself ended a lane. Steps in other lanes may wait for its steps."""


class LaneThreads:
    """Which lanes run. In Python 3.12 an interrupted `Thread.join` takes a running
    thread for an ended one."""

    def __init__(self, run_lane: Callable[[str, list[Step]], None]):
        self.run_lane = run_lane
        self.begun: set[str] = set()
        self.ended: set[str] = set()
        self.change = threading.Event()
        self.died: LaneDiedError | None = None

    def run(self, lane: str, steps: list[Step]) -> None:
        self.begun.add(lane)
        try:
            self.run_lane(lane, steps)
        except Exception as error:
            self.died = LaneDiedError(f"the lane {lane} died of {error!r}")
            self.died.__cause__ = error
        finally:
            self.ended.add(lane)
            self.change.set()

    def running(self) -> bool:
        return len(self.ended) < len(self.begun)

    def over(self, count: int, seconds: float) -> bool:
        """Whether that many lanes ended, after a wait for the next one to end."""
        if len(self.ended) < count and self.change.wait(seconds):
            self.change.clear()
        if self.died is not None:
            raise self.died
        return len(self.ended) == count


class Interrupts:
    """What SIGINT and SIGTERM do to a gate. The first one raises KeyboardInterrupt. Every later one
    only cuts the waits of the shutdown short, so it can never keep a step alive. A gate whose
    output nobody reads any more ends like after a signal. Ctrl-C ends `gate | tee log` in either
    order, so the first signal after that cuts nothing short."""

    def __init__(self):
        self.received = 0
        self.reader_lost = False

    def lose_reader(self) -> None:
        self.reader_lost = True

    def watch(self) -> None:
        for signum in (signal.SIGINT, signal.SIGTERM):
            signal.signal(signum, self.receive)

    def receive(self, _signum: int, _frame: object) -> None:
        self.received += 1
        if self.received == 1 and not self.reader_lost:
            raise KeyboardInterrupt

    def again(self) -> bool:
        return self.received > 1


def run_interruptible(runner: Runner) -> list[str] | None:
    """Run the gate and return None after SIGINT or SIGTERM, once the teardown steps ran."""
    try:
        runner.interrupts.watch()
        with watched_output(runner.interrupts.lose_reader):
            return run_sampled(runner)
    except KeyboardInterrupt:
        print("gate: interrupted", flush=True)
        return None


def run_sampled(runner: Runner) -> list[str]:
    if runner.sampler is None:
        return runner.run()
    runner.sampler.start()
    try:
        return runner.run()
    finally:
        runner.sampler.stop()


def print_plan(
    mode: str, base: str | None, selection: Selection, planned: list[PlannedStep], extras: list[str]
) -> None:
    print(f"gate: mode {mode}" + (f" against {base}" if base else ""))
    for reason in selection.reasons:
        print(f"gate: {reason}")
    for extra in extras:
        print(f"gate: {extra}")
    print("gate: steps")
    for item in planned:
        print(f"gate:   {item.step.lane}/{item.step.name} ({item.reason})")


def cache_environment(environment: dict[str, str], wrapper_line: str) -> list[str]:
    home = Path.home()
    environment.setdefault("CARGO_HOME", str(home / ".cargo"))
    environment.setdefault("GRADLE_USER_HOME", str(home / ".gradle"))
    lines = [
        f"CARGO_HOME {environment['CARGO_HOME']}",
        f"GRADLE_USER_HOME {environment['GRADLE_USER_HOME']}",
        wrapper_line,
    ]
    return [f"cache: {line}" for line in lines]


WORKER_VARIABLES = (
    "BAUKIT_GATE_WORKERS",
    "CARGO_BUILD_JOBS",
    "NEXTEST_TEST_THREADS",
    "RUST_TEST_THREADS",
    "VITEST_MAX_WORKERS",
    "E2E_WORKERS",
    "BAUKIT_QA_GRADLE_WORKERS",
    "BAUKIT_QA_NATIVE_JOBS",
)
NEXTEST_THREADS_VARIABLE = "NEXTEST_TEST_THREADS"
DEFAULT_WORKER_CAPS = {"E2E_WORKERS": 4}


def worker_caps(settings: dict) -> dict[str, int]:
    gate = settings.get("gate", {})
    caps = gate.get("worker-caps", {}) if isinstance(gate, dict) else {}
    return dict(caps) if isinstance(caps, dict) else {}


def most_browser_workers(settings: dict) -> int:
    return (DEFAULT_WORKER_CAPS | worker_caps(settings))["E2E_WORKERS"]


def worker_caps_error(settings: dict) -> str | None:
    gate = settings.get("gate", {})
    if not isinstance(gate, dict) or not isinstance(gate.get("worker-caps", {}), dict):
        return "gate: gate.worker-caps must be a table of variable names to positive integers"
    for name, cap in worker_caps(settings).items():
        if name not in WORKER_VARIABLES:
            return (
                f"gate: gate.worker-caps names unknown variable {name}; "
                f"known: {', '.join(WORKER_VARIABLES)}"
            )
        if isinstance(cap, bool) or not isinstance(cap, int) or cap < 1:
            return f"gate: gate.worker-caps.{name} must be a positive integer, got {cap!r}"
    return None


def emulator_grant_environment(
    environment: dict[str, str], emulator_step: bool, cores: int
) -> None:
    environment.pop(EMULATOR_GRANT_VARIABLE, None)
    if emulator_step:
        environment[EMULATOR_GRANT_VARIABLE] = str(cores)


def worker_environment(
    environment: dict[str, str],
    workers: int,
    caps: dict[str, int] | None = None,
    nextest: int = DEFAULT_NEXTEST_THREADS,
) -> None:
    """Give every tool the step's worker cores, and nextest its own thread count.

    A browser worker uses more than one core, so the step starts fewer of them than it has cores.
    """
    caps = DEFAULT_WORKER_CAPS | (caps or {})
    counts = {
        NEXTEST_THREADS_VARIABLE: nextest,
        "E2E_WORKERS": workers // CORES_PER_BROWSER_WORKER,
    }
    for name in WORKER_VARIABLES:
        wanted = counts.get(name, workers)
        environment[name] = str(max(1, min(wanted, caps.get(name, wanted))))


def rust_packages(
    cargo_workspace: str | None,
    mode: str,
    selection: Selection,
    changed: list[str],
    environment: dict[str, str],
) -> str | None:
    """State the crates of this run in the environment. Returns the plan line of an affected run."""
    environment[RUST_PACKAGES_VARIABLE] = ALL_PACKAGES
    if not cargo_workspace or mode != "affected":
        return None
    manifest = Path(cargo_workspace)
    tokens = frozenset(base_token(token) for token in selection.tokens)
    workspace = manifest.parent.as_posix()
    if not tokens & RUST_TOKENS and not any(path.startswith(f"{workspace}/") for path in changed):
        environment[RUST_PACKAGES_VARIABLE] = NO_PACKAGES
        return f"rust packages: {NO_PACKAGES}"
    metadata = json.loads(
        run_process(
            [
                "cargo",
                "metadata",
                "--format-version",
                "1",
                "--no-deps",
                "--manifest-path",
                str(manifest),
            ],
            capture_output=True,
            text=True,
            check=True,
        ).stdout
    )
    members, dependents = workspace_members(metadata, Path.cwd())
    packages = rust_scope(changed, tokens, workspace, members, dependents)
    environment[RUST_PACKAGES_VARIABLE] = packages
    return f"rust packages: {packages.replace(' ', ', ')}"


def step_nextest_threads(settings: dict) -> int:
    return nextest_threads(settings, total_memory_mb(), worker_memory_mb())


def worker_memory_mb() -> int:
    return int(os.environ.get("BAUKIT_GATE_WORKER_MEMORY_MB", DEFAULT_WORKER_MEMORY_MB))


def worker_budget(
    planned: list[PlannedStep],
    light: frozenset[str],
    settings: dict,
    environment: dict[str, str],
    extras: list[str],
) -> CoreBudget:
    cores = int(os.environ.get("BAUKIT_GATE_CORES") or os.cpu_count() or 1)
    pool = CorePool.from_environment(os.environ, max(1, cores))
    lanes = heavy_lanes(planned, light)
    budget = CoreBudget(
        cores,
        total_memory_mb(),
        worker_memory_mb(),
        EmulatorReserve(
            emulator_cores(settings, environment), emulator_steps(settings, environment)
        ),
        pool,
    )
    budget.require_minimums(min_cores(settings))
    caps = core_caps(settings, [item.step.name for item in planned], environment)
    budget.cap_cores(caps.cores)
    extras.extend(cost_lines(step_costs(settings)))
    if pool is not None:
        slots = len(pool.slots())
        extras.append(f"cores: {budget.cores} of {slots} slots shared through {pool.directory}")
    workers = budget.share(len(lanes))
    threads = step_nextest_threads(settings)
    worker_environment(environment, workers, worker_caps(settings), threads)
    extras.append(f"workers: nextest runs {environment[NEXTEST_THREADS_VARIABLE]} tests at once")
    extras.append(
        f"workers: {cores} cores across {len(lanes)} lanes "
        f"({', '.join(lanes) or 'none'}): {workers} per lane"
    )
    extras.append(
        f"workers: lanes share {budget.cores} cores; a finished lane frees its share; "
        f"{', '.join(sorted(budget.emulator_steps))} keeps {budget.emulator_cores} "
        f"for the emulators, held once only steps of up to {SHORT_STEP_SECONDS} s are left before "
        "them; "
        f"light: {', '.join(sorted(LIGHT_LANES | light))}"
    )
    if budget.minimums:
        minimums = ", ".join(f"{name} {cores}" for name, cores in sorted(budget.minimums.items()))
        extras.append(f"workers: minimum cores, held back until the step starts: {minimums}")
    if budget.maximums:
        maximums = ", ".join(
            f"{name} {cores}{' (default)' if name in caps.defaults else ''}"
            for name, cores in sorted(budget.maximums.items())
        )
        extras.append(f"workers: most cores a step gets, step costs on top: {maximums}")
    extras.extend(browser_lines(planned, budget, settings))
    return budget


def browser_lines(planned: list[PlannedStep], budget: CoreBudget, settings: dict) -> list[str]:
    """How many browser workers each browser step starts at most, and the cores they take."""
    most = most_browser_workers(settings)
    counts = []
    for name in sorted(BROWSER_STEPS & {item.step.name for item in planned}):
        cores = budget.capped(name, budget.cores)
        workers = max(1, min(most, cores // CORES_PER_BROWSER_WORKER))
        counts.append(f"{name} {workers}")
    if not counts:
        return []
    return [
        f"workers: a browser worker takes {CORES_PER_BROWSER_WORKER} cores, "
        f"most browser workers a step starts: {', '.join(counts)}"
    ]


def unknown_names_error(settings: dict, light: frozenset[str], steps: list[Step]) -> str | None:
    unknown = unknown_light(light, steps)
    if unknown:
        return f"gate: quality.light names unknown lanes or steps: {', '.join(unknown)}"
    names = {*(step.name for step in steps), *(step.lane for step in steps)}
    unknown = unknown_resource_members(settings, names)
    if unknown:
        return (
            "gate: quality.resources, quality.shared_resources and quality.creator_resources "
            f"name unknown lanes or steps: {', '.join(unknown)}"
        )
    return None


def fast_lane_wait_error(steps: list[Step], resources: list[ResourceRule]) -> str | None:
    by_name = {step.name: step for step in steps}
    for step in steps:
        if step.lane != FAST_LANE:
            continue
        waiting = first_locking_dependency(step, by_name, resources)
        if waiting:
            return (
                f"gate: fast-lane step {step.name} runs after {waiting}, which takes locks and so "
                f"waits for the fast lane; move {step.name} out of the fast lane"
            )
    return None


def first_locking_dependency(
    step: Step, by_name: dict[str, Step], resources: list[ResourceRule]
) -> str | None:
    seen: set[str] = set()
    pending = list(step.after)
    while pending:
        name = pending.pop()
        dependency = by_name.get(name)
        if dependency is None or name in seen:
            continue
        seen.add(name)
        if dependency.lane != FAST_LANE and resources_for({name, dependency.lane}, resources):
            return name
        pending.extend(dependency.after)
    return None


def prepare_log_directory(path: Path) -> Path:
    directory = path.resolve()
    directory.mkdir(parents=True, exist_ok=True)
    for pattern in ("*.log", f"*{NO_STORE_SUFFIX}"):
        for stale in directory.glob(pattern):
            stale.unlink()
    shutil.rmtree(directory / REMOTE_DIRECTORY, ignore_errors=True)
    return directory


def log_directory_for(arguments: argparse.Namespace, environment: dict[str, str]) -> Path:
    log_directory = prepare_log_directory(Path(arguments.log_dir))
    environment["BAUKIT_GATE_LOG_DIR"] = str(log_directory)
    return log_directory


def lock_lines(planned: list[PlannedStep], sharing: HostSharing) -> list[str]:
    if sharing.locks is None:
        return []
    lines = [f"locks: {sharing.locks.directory}; heavy steps wait for the fast lane"]
    for item in planned:
        held = resources_for({item.step.name, item.step.lane}, sharing.resources)
        if held:
            lines.append(
                f"locks: {item.step.name} takes "
                f"{', '.join(need.token.replace('~', ' ') for need in held)}"
            )
    return lines


def lease_lines(
    planned: list[PlannedStep], sharing: HostSharing, light: frozenset[str]
) -> list[str]:
    if sharing.leases is None:
        return []
    lines = [f"leases: {sharing.leases.directory}"]
    for item in planned:
        if is_light(item.step, light):
            continue
        for rule in sharing.counted_by(item.step):
            shared = f", shared in {rule.group}" if rule.group else ""
            held = " (held by the caller)" if rule.name in sharing.leases.held else ""
            lines.append(
                f"leases: {item.step.name} takes one {rule.name} slot of "
                f"{rule.capacity}{shared}{held}"
            )
    return lines


def admission_lines(admission: Admission | None, planned: list[PlannedStep]) -> list[str]:
    if admission is None:
        return ["admission: off"]
    limits = admission.limits
    return [
        f"admission: heavy steps start below {limits.max_load_per_core:g} load and "
        f"{limits.max_runnable_per_core:g} runnable per core, above "
        f"{limits.min_mem_available_percent:g}% MemAvailable and below "
        f"{limits.max_psi_some_avg10:g} PSI, each tightened by a band of {limits.band:g}; "
        f"{limits.settle_seconds:g} s settle, at most {limits.max_wait_seconds:g} s wait",
        *(
            f"admission: {name} starts below {admission.quiet_steps[name]:g} load per core"
            for name in (item.step.name for item in planned)
            if name in admission.quiet_steps
        ),
    ]


def wait_lines(waits: dict[str, tuple[str, ...]]) -> list[str]:
    return [f"waits: {name} starts after {', '.join(waited)}" for name, waited in waits.items()]


def host_sharing(
    planned: list[PlannedStep],
    settings: dict,
    environment: dict[str, str],
    command: list[str],
    log_directory: Path,
) -> HostSharing:
    return HostSharing(
        ResourceLocks.from_environment(environment),
        without_android_steps(resource_map(settings), settings, environment),
        step_waits([item.step for item in planned], waits_for_settings(settings)),
        HostSampler.from_environment(environment, log_directory / HOST_LOG),
        SlotLeases.from_environment(environment),
        without_android_steps(counted_map(settings, environment), settings, environment),
        slot_group_of(settings),
        Admission.from_environment(
            environment, admission_limits(settings), log_directory, quiet_steps(settings)
        ),
        emulator_span(
            [item.step for item in planned], settings, environment, command, log_directory
        ),
    )


def sharing_lines(planned: list[PlannedStep], sharing: HostSharing, settings: dict) -> list[str]:
    return [
        *admission_lines(sharing.admission, planned),
        *lock_lines(planned, sharing),
        *lease_lines(planned, sharing, light_settings(settings)),
        *wait_lines(sharing.waits),
    ]


def gate_machinery(arguments: argparse.Namespace) -> Machinery:
    files = [Path(part) for part in shlex.split(arguments.script) if Path(part).is_file()]
    modules = Path(__file__).resolve().parent.glob("*.py")
    files.extend(path for path in modules if not path.name.endswith(".test.py"))
    runner_module = sys.modules[run_process.__module__].__file__
    if runner_module:
        files.append(Path(runner_module))
    return Machinery(Path(arguments.settings), tuple(files))


def remote_workers(settings: dict) -> dict[str, int | None]:
    """Each worker variable with its limit; the other host's cores and memory set the rest."""
    limits = DEFAULT_WORKER_CAPS | worker_caps(settings)
    threads = step_nextest_threads(settings)
    limits[NEXTEST_THREADS_VARIABLE] = min(threads, limits.get(NEXTEST_THREADS_VARIABLE, threads))
    return {name: limits.get(name) for name in WORKER_VARIABLES}


def remote_request(
    arguments: argparse.Namespace, steps: list[Step], settings: dict, environment: dict[str, str]
) -> OpenRequest:
    limits = admission_limits(settings)
    return OpenRequest(
        settings,
        environment,
        Path.cwd(),
        GateFacts(
            tuple(shlex.split(arguments.script)),
            arguments.settings,
            {step.name: step.after for step in steps},
            remote_workers(settings),
            worker_memory_mb(),
            settings,
        ),
        Admission.from_environment(environment, limits, Path(arguments.log_dir)) is not None,
        arguments.plan,
        steps_with_emulators(steps, settings),
    )


def result_cache(
    arguments: argparse.Namespace,
    planned: list[PlannedStep],
    settings: dict,
    environment: dict[str, str],
) -> tuple[ResultCache | None, str]:
    request = CacheRequest(
        [StepSpec(item.step.name, item.step.mode, item.step.tokens) for item in planned],
        settings,
        input_map(settings),
        gate_machinery(arguments),
        environment,
        arguments.no_cache,
        emulator_steps=steps_with_emulators([item.step for item in planned], settings),
        find_reads=functools.partial(
            image_reads, settings=settings, script=arguments.script, matches=matches
        ),
    )
    return open_cache(request, run_git)


def cached_passes(
    planned: list[PlannedStep], cache: ResultCache | None, line: str, environment: dict[str, str]
) -> tuple[CachedRun, list[PlannedStep]]:
    """Look up cached passes and return them with the steps that really run."""
    passes = cached_steps(cache, {item.step.name: item.step.after for item in planned})
    running = [item for item in planned if item.step.name not in passes]
    environment["BAUKIT_GATE_STEPS"] = " ".join(item.step.name for item in running)
    return CachedRun(cache, passes, line), running


def mark_cached(planned: list[PlannedStep], cached: CachedRun) -> list[PlannedStep]:
    now = time.time()
    return [
        PlannedStep(
            item.step, f"{item.reason}; cached, {cached.passes[item.step.name].describe(now)}"
        )
        if item.step.name in cached.passes
        else item
        for item in planned
    ]


def print_cache_notes(cached: CachedRun) -> None:
    for note in cached.cache.notes if cached.cache else []:
        print(f"gate: {note}")


def report_cache_hits(planned: list[PlannedStep], cached: CachedRun, log_directory: Path) -> None:
    print_cache_notes(cached)
    stats = cache_stats([item.step.name for item in planned], cached)
    write_cache_stats(log_directory / CACHE_STATS, stats)
    print(
        f"gate: {len(stats['cached'])} of {stats['planned']} steps came from the result cache, "
        f"{len(stats['stored'])} passes stored; see {log_directory / CACHE_STATS}"
    )


def report_uncounted(runner: Runner) -> None:
    uncounted = uncounted_steps({name: record.counts for name, record in runner.records.items()})
    if uncounted:
        print(f"gate: steps that cannot count what they checked: {'; '.join(uncounted)}")


def report_reruns(runner: Runner) -> None:
    for step, record in runner.records.items():
        for host, jobs in record.rerun_jobs.items():
            print(
                f"gate: {step} ran again on {host}, because its build went over the memory limit, "
                f"and ended with {jobs} cargo job{'s' if jobs > 1 else ''}; "
                f"set workers or a higher memory-gib in [gate.remote.{step}]"
            )


def report_untested(runner: Runner) -> None:
    """The last lines of a gate, so that nobody takes its pass for these checks."""
    untested = untested_steps({name: record.counts for name, record in runner.records.items()})
    for step in untested:
        print(f"gate: NOT TESTED: {step}")


def report_partial(runner: Runner) -> None:
    """The last lines of a gate for steps that checked part of their work and left the rest."""
    partial = partial_steps({name: record.counts for name, record in runner.records.items()})
    for step in partial:
        print(f"gate: partly tested: {step}")


def report_gaps(runner: Runner) -> None:
    report_untested(runner)
    report_partial(runner)


def plan_or_host_exit(
    plan_only: bool, settings: dict, planned: list[PlannedStep], environment: dict[str, str]
) -> int | None:
    if plan_only:
        return 0
    names = [item.step.name for item in planned]
    problem = disk_error(settings, names, Path.cwd(), environment)
    if problem is None and names:
        problem = local_pins_error(MISE_FILE, environment) or sccache_server_error(environment)
    if problem:
        print(problem, file=sys.stderr)
        return 2
    return None


def run_environment(mode: str, base: str | None, selection: Selection) -> dict[str, str]:
    environment = dict(os.environ)
    environment.pop(SHARD_VARIABLE, None)
    environment.setdefault(DEVICE_OWNER_ENV, str(os.getpid()))
    environment[RUN_ID_VARIABLE] = uuid.uuid4().hex
    environment["BAUKIT_GATE_MODE"] = mode
    environment["BAUKIT_GATE_BASE"] = base or ""
    environment["BAUKIT_GATE_TOKENS"] = " ".join(sorted(selection.tokens))
    return environment


def host_summary(sampler: HostSampler | None, started_at: float) -> str | None:
    if sampler is None:
        return None
    worst = sampler.worst_since(started_at)
    return f"worst sample {worst.describe()}" if worst else None


def save_run_record(runner: Runner, mode: str, base: str | None, wall: int) -> None:
    started_at = runner.started_at
    write_timings(
        runner.log_directory / TIMINGS_JSON,
        RunRecord(
            mode,
            base,
            [item.step.name for item in runner.planned],
            round(started_at, 3),
            wall,
            pre_gate_wait(runner.environment, started_at),
            host_summary(runner.sampler, started_at),
            dict(runner.lane_seconds),
        ),
        list(runner.records.values()),
    )


@contextlib.contextmanager
def shared_jobserver(
    settings: dict, environment: dict[str, str], budget: CoreBudget, directory: Path
) -> Iterator[int]:
    """Yield the job count every cargo step gets, or 0 with the jobserver off."""
    if not jobserver_enabled(settings, environment):
        yield 0
        return
    jobs = budget.share(1)
    with jobserver(jobs - 1, directory) as fifo:
        jobserver_environment(environment, fifo, jobs - 1)
        print(f"gate: cargo steps share a jobserver of {jobs} jobs at {fifo}", flush=True)
        yield jobs


def cost_lines(costs: dict[str, StepCost]) -> list[str]:
    if not costs:
        return []
    listed = ", ".join(
        f"{name} {cost.cores} cores {cost.memory_gb} GiB" for name, cost in sorted(costs.items())
    )
    return [f"costs: external work charged on top of workers: {listed}"]


def tier_plan(
    arguments: argparse.Namespace, settings: dict, steps: list[Step], selection: Selection
) -> tuple[list[PlannedStep], list[str]]:
    """Plan the run; a full tier without --affected or --only leaves out unreached release-only
    steps. No changed path brings a release_run_only step into any run but the release tier."""
    planned = plan(steps, selection)
    release_only = release_only_steps(settings)
    if arguments.only is not None or arguments.tier == "release" or not release_only:
        return planned, []
    planned, left_out = leave_out_release_run_steps(planned, release_run_only_steps(settings))
    if arguments.affected:
        return planned, left_out
    reached = tier_selection(merge_base_changes(TIER_BASE), settings, TIER_BASE)
    selection.reasons.extend(reached.reasons)
    kept, skipped = apply_tier(planned, release_only, reached)
    return kept, left_out + skipped


def parse_only(value: str) -> tuple[str, ...]:
    return tuple(name for name in value.split(",") if name)


def only_error(arguments: argparse.Namespace, steps: list[Step]) -> str | None:
    """Reject an --only list that names nothing or unknown steps, or comes with --tier."""
    if arguments.only is None:
        return None
    if not arguments.only:
        return "gate: --only needs one or more step names, separated by commas"
    if arguments.tier is not None:
        return "gate: --only runs the named steps whatever the tier; drop --tier"
    known = {step.name for step in steps}
    unknown = [name for name in arguments.only if name not in known]
    if unknown:
        return (
            f"gate: --only names unknown steps: {', '.join(unknown)}; "
            "--list-steps prints the step table"
        )
    return None


def only_plan(
    planned: list[PlannedStep], names: tuple[str, ...], base: str | None
) -> tuple[list[PlannedStep], str | None]:
    """Keep the named steps and every step they run after, or say which name the run leaves out.

    A step that runs needs what the steps it lists as `after` install or build, the rule the
    result cache follows too, so they come along, and they come from the cache only when every
    step that runs after them does.
    """
    by_name = {item.step.name: item.step for item in planned}
    left_out = [name for name in names if name not in by_name]
    if left_out:
        why = (
            f"--affected {base} does not select them"
            if base
            else "steps of mode affected run only under --affected"
        )
        return [], f"gate: --only names steps this run leaves out: {', '.join(left_out)} ({why})"
    reasons = dict.fromkeys(names, ONLY_REASON)
    pending = list(names)
    while pending:
        name = pending.pop()
        for dependency in by_name[name].after:
            if dependency in by_name and dependency not in reasons:
                reasons[dependency] = f"runs before {name}"
                pending.append(dependency)
    kept = [
        PlannedStep(item.step, reasons[item.step.name])
        for item in planned
        if item.step.name in reasons
    ]
    return kept, None


def scope_reason(arguments: argparse.Namespace) -> str:
    if arguments.only is not None:
        return f"only {', '.join(arguments.only)} and the steps they run after"
    return f"tier {arguments.tier or DEFAULT_TIER}"


@dataclass
class RunPlan:
    mode: str
    selection: Selection
    changed: list[str]
    planned: list[PlannedStep]
    skipped: list[str]


def behind_main_error(arguments: argparse.Namespace) -> str | None:
    """Fetch main before the plan reads origin/main; return the message that stops a full run."""
    if arguments.plan:
        return None
    check = check_main(Path.cwd(), os.environ)
    if check.state is MainState.CONTAINED:
        return None
    full = arguments.affected is None and arguments.only is None
    if full and check.state is MainState.BEHIND:
        return f"gate: {check.message}"
    print(f"gate: warning: {check.message}", file=sys.stderr, flush=True)
    return None


def plan_run(arguments: argparse.Namespace, settings: dict, steps: list[Step]) -> RunPlan | str:
    """Select and plan the run's steps, or return the message that refuses the run."""
    if behind := behind_main_error(arguments):
        return behind
    if arguments.affected:
        changed = changed_files(arguments.affected)
        affected = settings.get("quality", {}).get("affected", {})
        unknown = unknown_tokens(affected, steps)
        if unknown:
            return f"gate: quality.affected names unknown lanes or steps: {', '.join(unknown)}"
        selection = select(
            changed,
            affected,
            shared_paths(settings),
            docs_only_paths(settings),
            replacing_globs(settings),
        )
    else:
        changed = []
        selection = Selection(True, [scope_reason(arguments)])
    mode = "affected" if arguments.affected and not selection.full else "full"
    planned, skipped = tier_plan(arguments, settings, steps, selection)
    if arguments.only is not None:
        planned, left_out = only_plan(planned, arguments.only, arguments.affected)
        if left_out:
            return left_out
    return RunPlan(mode, selection, changed, planned, skipped)


def skipped_entry(line: str) -> dict[str, str]:
    target, _, rest = line.partition(" (")
    lane, _, step = target.partition("/")
    return {"step": step, "lane": lane, "reason": rest.removesuffix(")")}


def plan_payload(arguments: argparse.Namespace, run_plan: RunPlan) -> dict[str, object]:
    ordered = sorted(run_plan.planned, key=lambda item: item.step.name)
    return {
        "mode": run_plan.mode,
        "tier": arguments.tier or DEFAULT_TIER,
        "full_gate": run_plan.mode == "full" or run_plan.selection.full,
        "base": arguments.affected,
        "steps": [item.step.name for item in ordered],
        "lanes": sorted({item.step.lane for item in ordered}),
        "skipped": [skipped_entry(line) for line in run_plan.skipped],
        "step_reasons": {item.step.name: item.reason for item in ordered},
    }


def validate_gate_settings(
    arguments: argparse.Namespace, settings: dict, light: list[str], steps: list[Step]
) -> str | None:
    return (
        only_error(arguments, steps)
        or unknown_names_error(settings, light, steps)
        or replacing_globs_error(settings)
        or fast_lane_wait_error(steps, resource_map(settings))
        or waits_for_error(steps, settings)
        or slot_groups_error(settings, {step.name for step in steps})
        or worker_caps_error(settings)
        or remote_error(
            settings,
            {step.name: step.after for step in steps},
            [step.name for step in steps if is_light(step, light)],
        )
        or remote_switch_error(dict(os.environ))
        or compiler_settings_error(settings)
        or min_cores_error(settings, steps)
        or max_cores_error(settings, steps)
        or step_costs_error(settings, {step.name for step in steps}, set(light))
        or jobserver_error(settings)
        or admission_error(settings)
        or quiet_steps_error(
            settings,
            {step.name for step in steps},
            {step.name for step in steps if is_light(step, light)},
        )
        or cache_settings_error(settings, [step.name for step in steps])
        or lane_budget_error(settings)
        or tiers_error(settings, steps)
        or allow_empty_error(settings, [step.name for step in steps])
        or capacity_error(dict(os.environ))
    )


def load_and_plan(
    arguments: argparse.Namespace,
) -> tuple[list[str], list[Step], dict, list[str], RunPlan] | int:
    if arguments.json and not arguments.plan:
        print("gate: --json requires --plan", file=sys.stderr)
        return 2
    script = shlex.split(arguments.script)
    listing = run_process(
        [*script, "--list-steps"], capture_output=True, text=True, check=True
    ).stdout
    steps = parse_steps(listing)
    settings = load_settings(Path(arguments.settings))
    light = light_settings(settings)
    if name_error := validate_gate_settings(arguments, settings, light, steps):
        print(name_error, file=sys.stderr)
        return 2
    run_plan = plan_run(arguments, settings, steps)
    if isinstance(run_plan, str):
        print(run_plan, file=sys.stderr)
        return 2
    if arguments.plan and arguments.json:
        print(json.dumps(plan_payload(arguments, run_plan), indent=2))
        return 0
    return script, steps, settings, light, run_plan


def run_command(arguments: argparse.Namespace) -> int:
    loaded = load_and_plan(arguments)
    if isinstance(loaded, int):
        return loaded
    script, steps, settings, light, run_plan = loaded
    mode, selection, changed = run_plan.mode, run_plan.selection, run_plan.changed
    planned, skipped = run_plan.planned, run_plan.skipped
    environment = run_environment(mode, arguments.affected, selection)
    packages = rust_packages(arguments.cargo_workspace, mode, selection, changed, environment)
    extras = [f"skipped {line}" for line in skipped] + ([packages] if packages else [])
    wrapper_line = choose_wrapper(environment, settings, arguments.no_compiler_cache)
    cache, cache_line = result_cache(arguments, planned, settings, environment)
    remote, remote_lines = open_remote(
        remote_request(arguments, steps, settings, environment),
        [item.step.name for item in planned if not (cache and cache.lookup(item.step.name))],
        run_git,
        cache,
    )
    with_emulators = steps_with_emulators(steps, settings)
    if emulator_line := emulator_settings_line(environment, with_emulators):
        extras.append(emulator_line)
    cached, running = cached_passes(planned, cache, cache_line, environment)
    extras.extend([cache_line, *remote_lines])
    budget = worker_budget(running, light, settings, environment, extras)
    extras.extend(cache_environment(environment, wrapper_line))
    sharing = host_sharing(
        running, settings, environment, [*script, "--step"], Path(arguments.log_dir)
    )
    extras.extend(sharing_lines(running, sharing, settings))
    print_plan(mode, arguments.affected, selection, mark_cached(planned, cached), extras)
    if (stop := plan_or_host_exit(arguments.plan, settings, running, environment)) is not None:
        return stop
    log_directory = log_directory_for(arguments, environment)
    slot_returns = SlotReturns(remote, log_directory)
    started = time.monotonic()
    with shared_jobserver(settings, environment, budget, log_directory) as jobs:
        runner = Runner(
            planned,
            RunContext(
                [*script, "--step"],
                log_directory,
                environment,
                worker_caps(settings),
                step_nextest_threads(settings),
                cached,
                step_costs(settings),
                jobs,
                shared_history_file(environment, run_git),
                remote,
                with_emulators,
                slot_returns,
            ),
            budget=budget,
            light=light,
            sharing=sharing,
        )
        try:
            failures = run_interruptible(runner)
        finally:
            slot_returns.return_rest()
    wall = round(time.monotonic() - started)
    save_run_record(runner, mode, arguments.affected, wall)
    if failures is None:
        return INTERRUPTED_EXIT
    with runner.timings_file.open("a") as output:
        output.write(f"total {wall}\n")
    report = budget_report(
        runner.timings,
        {lane: [step.name for step in steps] for lane, steps in runner.lanes().items()},
        runner.lane_seconds,
        wall,
        BudgetLimit(budget_minutes(settings, mode), mode),
    )
    over_lanes, budget_failures = lane_budget_verdict(
        runner.lane_seconds, lane_budget(settings, mode), mode
    )
    print("\n".join([*report, *over_lanes, *queue_report(runner.queued)]))
    print(
        f"gate: timings in {runner.timings_file} and {log_directory / TIMINGS_JSON}; "
        f"lane logs in {log_directory}; "
        f"host samples in {log_directory / HOST_LOG}"
    )
    report_cache_hits(planned, cached, log_directory)
    report_uncounted(runner)
    report_reruns(runner)
    failures.extend(budget_failures)
    if failures:
        print("gate: failed lanes: " + ", ".join(failures))
        report_gaps(runner)
        return 1
    print(f"gate: {arguments.name} passed in {wall} s")
    report_gaps(runner)
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    run = commands.add_parser("run")
    run.add_argument("--script", required=True)
    run.add_argument("--settings", required=True)
    run.add_argument("--log-dir", required=True)
    run.add_argument("--name", default="quality gate")
    scope = run.add_mutually_exclusive_group()
    scope.add_argument("--affected", metavar="BASE")
    scope.add_argument("--tier", choices=TIERS)
    run.add_argument("--only", metavar="STEP[,STEP...]", type=parse_only)
    run.add_argument("--cargo-workspace")
    run.add_argument("--plan", action="store_true")
    run.add_argument("--json", action="store_true")
    run.add_argument("--no-cache", action="store_true")
    run.add_argument("--no-compiler-cache", action="store_true")
    specs = commands.add_parser("check-specs")
    specs.add_argument("directory")
    arguments = parser.parse_args(argv)
    if arguments.command == "check-specs":
        violations = protected_spec_violations(Path(arguments.directory))
        print("\n".join(violations) or "gate: protected qa specs carry no @logic tag")
        return int(bool(violations))
    return run_command(arguments)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
