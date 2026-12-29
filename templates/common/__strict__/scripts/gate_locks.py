"""Host-wide resource locks and a shared core pool for concurrent gates.

`BAUKIT_GATE_LOCK_DIR` holds one `<resource>.lock` file per host resource. A step locks it
exclusively, shared with other shared holders, or as a creator with other creators.
`BAUKIT_GATE_CORE_POOL` holds `slot-<n>.lock` files, one per core of the gate with the most cores.
Both rely on flock, so the kernel frees them when a gate dies. File descriptors stay
non-inheritable, so no child of a step keeps a lock alive.

Counted resources admit `capacity` holders machine-wide: `BAUKIT_HEAVY_SLOT_DIR` holds
`<resource>.slot-<n>.lock` files, and a heavy step leases one slot of each counted resource it
maps to for as long as it runs. `python3 gate_locks.py lease RESOURCE -- COMMAND` does the same
for a command run outside the gate.

`${XDG_CACHE_HOME:-$HOME/.cache}/baukit/android-emulators.lock` is held by whoever runs local
Android emulators, in a gate or outside one. A gate takes it together with one slot of each counted
resource it needs until its emulators stop, or takes none of them and tries again. So whoever has
the emulators also has its slots, and a waiting gate holds nothing. It takes the per-step locks
after them. `gate_keeper.py` then holds the host lock until the emulators are proven to be gone.
"""

from __future__ import annotations

import argparse
import fcntl
import json
import os
import re
import signal
import sys
import threading
import time
import uuid
from collections.abc import Callable, Iterator, Mapping
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass
from enum import Enum
from pathlib import Path

from gate_keeper import EMULATOR_HOST_ENV, MANUAL_STOP, Keeper
from gate_processes import LockBusyError, Process, flock_within, never
from process_runner import start_process

LOCK_DIR_ENV = "BAUKIT_GATE_LOCK_DIR"
CORE_POOL_ENV = "BAUKIT_GATE_CORE_POOL"
RESOURCE_ORDER = ("android", "docker-network")
POOL_POLL_SECONDS = 0.2
LOCK_POLL_SECONDS = 0.05
TICKET_READ_BYTES = 4096
LOCK_MODE = 0o600
HEAVY_SLOT_DIR_ENV = "BAUKIT_HEAVY_SLOT_DIR"
HEAVY_SLOT_HELD_ENV = "BAUKIT_HEAVY_SLOT_HELD"
CAPACITY_ENV = "BAUKIT_GATE_RESOURCE_CAPACITY"
LEASE_POLL_SECONDS = 0.5
SLOT_WAIT_ENV = "BAUKIT_GATE_SLOT_WAIT_SECONDS"
SLOT_WAIT_SECONDS = 7200.0
EMULATOR_RESOURCE = "android"
EMULATOR_HOST = "android-emulators"
EMULATOR_HOST_WAIT_ENV = "BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS"
EMULATOR_HOST_WAIT_SECONDS = 7200.0
EMULATOR_WAIT_NOTICE_SECONDS = 300.0
QA_STATE_DIR_ENV = "BAUKIT_QA_STATE_DIR"
CORE_SLOT = re.compile(r"slot-(\d+)\.lock")
SLOT_NAME = re.compile(r"(.+)\.slot-\d+\.lock")
DEFAULT_CAPACITY = {"docker-heavy": 2, "emulator-browser": 2}
DEFAULT_COUNTED = {
    "emulator-browser": ("android-boot", "android-e2e", "playwright", "webkit-repeats"),
    "docker-heavy": ("rust-tests", "full-stack-e2e"),
}
SIGNAL_EXIT_BASE = 128
USAGE_EXIT = 2
FORWARDED_SIGNALS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)


class Mode(Enum):
    """How a step holds a resource. The value is its ticket token suffix."""

    EXCLUSIVE = ""
    SHARED = "~shared"
    CREATOR = "~creator"


MODE_KEYS = {
    "resources": Mode.EXCLUSIVE,
    "shared_resources": Mode.SHARED,
    "creator_resources": Mode.CREATOR,
}
DEFAULT_RESOURCES = {
    Mode.EXCLUSIVE: {
        "android": ("android-boot", "android-e2e", "android-debug"),
        "docker-network": ("full-stack-e2e",),
    },
    Mode.CREATOR: {"docker-network": ("android-e2e",)},
}
GROUP_FILE = {Mode.SHARED: "shared", Mode.CREATOR: "creator"}
OTHER_GROUP = {Mode.SHARED: Mode.CREATOR, Mode.CREATOR: Mode.SHARED}


@dataclass(frozen=True)
class Need:
    """A resource a step locks. Holders in one shared or creator mode run together."""

    resource: str
    mode: Mode = Mode.EXCLUSIVE

    @property
    def token(self) -> str:
        return self.resource + self.mode.value

    @classmethod
    def parse(cls, token: str) -> Need:
        for mode in (Mode.SHARED, Mode.CREATOR):
            if token.endswith(mode.value):
                return cls(token.removesuffix(mode.value), mode)
        return cls(token)

    def conflicts_with(self, other: Need) -> bool:
        if self.resource != other.resource:
            return False
        return self.mode is Mode.EXCLUSIVE or self.mode is not other.mode


@dataclass(frozen=True)
class LockWait:
    resource: str
    seconds: int

    def describe(self) -> str:
        return f"waited {self.seconds} s for {self.resource}.lock"


@dataclass(frozen=True)
class ResourceRule:
    name: str
    members: frozenset[str]
    mode: Mode = Mode.EXCLUSIVE


def resource_map(settings: Mapping) -> list[ResourceRule]:
    """Merge the template defaults with `[quality.resources]`, `[quality.shared_resources]`
    and `[quality.creator_resources]`. Entries that name a counted resource go to
    `counted_map` instead."""
    quality = settings.get("quality", {})
    rules = []
    for key, mode in MODE_KEYS.items():
        merged = {name: set(members) for name, members in DEFAULT_RESOURCES.get(mode, {}).items()}
        for name, members in quality.get(key, {}).items():
            if mode is Mode.EXCLUSIVE and name in DEFAULT_CAPACITY:
                continue
            merged.setdefault(name, set()).update(members)
        rules.extend(
            ResourceRule(name, frozenset(members), mode) for name, members in merged.items()
        )
    return rules


def resource_rank(need: Need) -> tuple[int, str]:
    known = (
        RESOURCE_ORDER.index(need.resource)
        if need.resource in RESOURCE_ORDER
        else len(RESOURCE_ORDER)
    )
    return known, need.resource


def resources_for(names: set[str], rules: list[ResourceRule]) -> list[Need]:
    """Return what a step with these names (step name and lane) locks, in lock order.

    A step that matches a resource in more than one mode locks it exclusively.
    """
    modes: dict[str, set[Mode]] = {}
    for rule in rules:
        if rule.members & names:
            modes.setdefault(rule.name, set()).add(rule.mode)
    needed = [
        Need(name, found.pop() if len(found) == 1 else Mode.EXCLUSIVE)
        for name, found in modes.items()
    ]
    return sorted(needed, key=resource_rank)


def unknown_resource_members(settings: Mapping, lanes_and_steps: set[str]) -> list[str]:
    quality = settings.get("quality", {})
    configured = [members for key in MODE_KEYS for members in quality.get(key, {}).values()]
    return sorted({member for members in configured for member in members} - lanes_and_steps)


def open_locked(path: Path) -> int:
    path.parent.mkdir(parents=True, exist_ok=True)
    return os.open(path, os.O_RDWR | os.O_CREAT | os.O_CLOEXEC, LOCK_MODE)


@dataclass(frozen=True)
class FileLock:
    path: Path
    flag: int
    probe: bool = False


def file_locks(directory: Path, need: Need) -> list[FileLock]:
    """Return the flock files a need takes, in order.

    Every holder takes `<resource>.lock`, so an exclusive holder of any version excludes all
    others. A shared or creator holder takes it shared, takes its own group file shared, and
    then probes the other group's file exclusively and lets it go again. Each group raises its
    flag before it looks at the other's, so of two arrivals from opposite groups at most one
    passes, and a holder keeps its flag until it ends.
    """
    main = directory / f"{need.resource}.lock"
    if need.mode is Mode.EXCLUSIVE:
        return [FileLock(main, fcntl.LOCK_EX)]

    def group(mode: Mode) -> Path:
        return directory / f"{need.resource}.{GROUP_FILE[mode]}.lock"

    return [
        FileLock(main, fcntl.LOCK_SH),
        FileLock(group(need.mode), fcntl.LOCK_SH),
        FileLock(group(OTHER_GROUP[need.mode]), fcntl.LOCK_EX, probe=True),
    ]


class ResourceLocks:
    """Fair, all-or-nothing resource locks.

    A step queues a ticket naming every resource it needs and how. It tries the resource
    locks, all in one pass without blocking, only when no earlier live ticket conflicts with
    it. Two tickets conflict when they name one resource and do not both want it shared or
    both as creators. It never holds one lock while it waits for another, and a later step
    cannot overtake an earlier conflicting step, so shared arrivals cannot starve an exclusive
    waiter or a creator, and the wait is bounded by the holders ahead.
    """

    def __init__(self, directory: Path):
        self.directory = directory
        self.queue = directory / "queue"

    @classmethod
    def from_environment(cls, environment: Mapping[str, str]) -> ResourceLocks | None:
        directory = environment.get(LOCK_DIR_ENV)
        return cls(Path(directory)) if directory else None

    def enqueue(self, resources: list[Need]) -> tuple[int, Path]:
        self.queue.mkdir(parents=True, exist_ok=True)
        unique = uuid.uuid4().hex
        pending = self.queue / f"{unique}.pending"
        descriptor = os.open(pending, os.O_RDWR | os.O_CREAT | os.O_CLOEXEC, LOCK_MODE)
        fcntl.flock(descriptor, fcntl.LOCK_EX)
        os.write(descriptor, "\n".join(need.token for need in resources).encode())
        with ordering_lock(self.directory):
            ticket = self.queue / f"{time.time_ns():020d}-{unique}.ticket"
            os.rename(pending, ticket)
        return descriptor, ticket

    def blocked_by_earlier(self, ticket: Path, resources: list[Need]) -> bool:
        for other in sorted(self.queue.glob("*.ticket")):
            if other.name >= ticket.name:
                break
            wanted = live_ticket_resources(other)
            if any(mine.conflicts_with(theirs) for mine in resources for theirs in wanted):
                return True
        return False

    def try_take(self, resources: list[Need], stack: ExitStack) -> bool:
        taken: list[int] = []
        for lock in (lock for need in resources for lock in file_locks(self.directory, need)):
            descriptor = open_locked(lock.path)
            try:
                fcntl.flock(descriptor, lock.flag | fcntl.LOCK_NB)
            except BlockingIOError:
                os.close(descriptor)
                for held in taken:
                    os.close(held)
                return False
            if lock.probe:
                os.close(descriptor)
            else:
                taken.append(descriptor)
        for descriptor in taken:
            stack.callback(os.close, descriptor)
        return True

    @contextmanager
    def hold(self, resources: list[Need]) -> Iterator[list[LockWait]]:
        started = time.monotonic()
        descriptor, ticket = self.enqueue(resources)
        with ExitStack() as stack:
            try:
                while self.blocked_by_earlier(ticket, resources) or not self.try_take(
                    resources, stack
                ):
                    time.sleep(LOCK_POLL_SECONDS)
            finally:
                ticket.unlink(missing_ok=True)
                os.close(descriptor)
            waited = round(time.monotonic() - started)
            yield [LockWait(need.resource, waited) for need in resources]


@contextmanager
def ordering_lock(directory: Path) -> Iterator[None]:
    path = directory / "queue.lock"
    descriptor = open_locked(path)
    try:
        flock_within(descriptor, path)
        yield
    finally:
        os.close(descriptor)


def live_ticket_resources(ticket: Path) -> set[Need]:
    """Return the resources of a ticket whose owner is alive, and drop dead tickets."""
    try:
        descriptor = os.open(ticket, os.O_RDWR | os.O_CLOEXEC)
    except FileNotFoundError:
        return set()
    try:
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            text = os.read(descriptor, TICKET_READ_BYTES).decode()
            return {Need.parse(token) for token in text.split()}
        ticket.unlink(missing_ok=True)
        return set()
    finally:
        os.close(descriptor)


def describe_waits(waits: list) -> str:
    return ", ".join(wait.describe() for wait in waits)


class CorePool:
    """Slot files that concurrent gates take with non-blocking flock.

    The pool has as many slots as the gate with the most cores brought. A gate holds at most `size`
    of them, whichever are free. It takes the highest first, because a gate from before 0.53.0 only
    uses the lowest ones, up to its own size.
    """

    def __init__(self, directory: Path, size: int):
        self.directory = directory
        self.size = size
        self.held: list[int] = []
        self.guard = threading.Lock()
        self.registration = self.register()
        for number in range(size):
            os.close(open_locked(self.slot(number)))

    @classmethod
    def from_environment(cls, environment: Mapping[str, str], size: int) -> CorePool | None:
        directory = environment.get(CORE_POOL_ENV)
        return cls(Path(directory), size) if directory else None

    def register(self) -> int:
        name = f"{os.getpid()}-{uuid.uuid4().hex}.gate"
        with ordering_lock(self.directory):
            descriptor = open_locked(self.directory / "gates" / name)
            fcntl.flock(descriptor, fcntl.LOCK_EX)
        return descriptor

    def live_gates(self) -> int:
        """Count the gates that registered in this pool and still run, this one included."""
        live = 0
        with ordering_lock(self.directory):
            for gate in (self.directory / "gates").glob("*.gate"):
                live += self.is_running(gate)
        return max(1, live)

    @staticmethod
    def is_running(gate: Path) -> bool:
        descriptor = os.open(gate, os.O_RDWR | os.O_CLOEXEC)
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
        finally:
            os.close(descriptor)
        gate.unlink(missing_ok=True)
        return False

    def slot(self, number: int) -> Path:
        return self.directory / f"slot-{number}.lock"

    def slots(self) -> list[int]:
        """Return the numbers of every slot in the pool, the highest first."""
        matches = (CORE_SLOT.fullmatch(path.name) for path in self.directory.iterdir())
        return sorted((int(match.group(1)) for match in matches if match), reverse=True)

    def fair_share(self) -> int:
        """Return the cores this gate gets when all live gates split the pool."""
        return min(self.size, max(1, len(self.slots()) // self.live_gates()))

    def try_take(self, want: int) -> list[int]:
        """Take up to `want` free slots, and no more than this gate may still hold."""
        want = min(want, self.size - len(self.held))
        taken: list[int] = []
        for number in self.slots():
            if len(taken) == want:
                break
            descriptor = open_locked(self.slot(number))
            try:
                fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                os.close(descriptor)
                continue
            taken.append(descriptor)
        return taken

    def acquire(self, want: int, minimum: int) -> int:
        while True:
            with self.guard:
                taken = self.try_take(want)
                if len(taken) >= minimum:
                    self.held.extend(taken)
                    return len(taken)
                self.close(taken)
            time.sleep(POOL_POLL_SECONDS)

    def release(self, cores: int) -> None:
        with self.guard:
            released = [self.held.pop() for _ in range(min(cores, len(self.held)))]
        self.close(released)

    def available(self) -> int:
        with self.guard:
            probe = self.try_take(self.size)
            self.close(probe)
        return len(probe)

    @staticmethod
    def close(descriptors: list[int]) -> None:
        for descriptor in descriptors:
            os.close(descriptor)


@dataclass(frozen=True)
class CountedRule:
    """A machine-wide resource that admits `capacity` holders, one per slot file. The steps of
    a `group` that run at the same time are one holder."""

    name: str
    members: frozenset[str]
    capacity: int
    group: str | None = None


@dataclass(frozen=True)
class Lease:
    resource: str
    slot: Path | None
    seconds: int

    def describe(self) -> str:
        if self.slot is None:
            return f"{self.resource} slot held by the caller"
        return f"waited {self.seconds} s for {self.slot.name}"


def parse_capacities(text: str) -> dict[str, int]:
    """Parse `name=N` pairs separated by spaces or commas, for the default counted resources."""
    capacities = {}
    for pair in text.replace(",", " ").split():
        name, _, value = pair.partition("=")
        if name not in DEFAULT_CAPACITY or not value.isdigit() or int(value) < 1:
            raise ValueError(
                f"{CAPACITY_ENV} needs name=N with N >= 1 for "
                f"{', '.join(DEFAULT_CAPACITY)}; got {pair!r}"
            )
        capacities[name] = int(value)
    return capacities


def counted_map(settings: Mapping, environment: Mapping[str, str]) -> list[CountedRule]:
    """Merge the default counted resources with the `[quality.resources]` entries that name
    one, and the capacities in `BAUKIT_GATE_RESOURCE_CAPACITY`."""
    capacities = {**DEFAULT_CAPACITY, **parse_capacities(environment.get(CAPACITY_ENV, ""))}
    merged = {name: set(members) for name, members in DEFAULT_COUNTED.items()}
    for name, members in settings.get("quality", {}).get("resources", {}).items():
        if name in DEFAULT_CAPACITY:
            merged[name].update(members)
    return [
        CountedRule(name, frozenset(members), capacities[name])
        for name, members in sorted(merged.items())
    ]


def counted_for(names: set[str], rules: list[CountedRule]) -> list[CountedRule]:
    """Return the counted resources a step with these names leases, in lease order."""
    return [rule for rule in rules if rule.members & names]


def slot_group_of(settings: Mapping) -> dict[str, str]:
    """Return the `[quality.slot_groups]` group of each step that has one."""
    groups = settings.get("quality", {}).get("slot_groups", {})
    return {step: group for group, steps in groups.items() for step in steps}


def slot_groups_error(settings: Mapping, step_names: set[str]) -> str | None:
    group_of: dict[str, str] = {}
    for group, steps in settings.get("quality", {}).get("slot_groups", {}).items():
        unknown = sorted(set(steps) - step_names)
        if unknown:
            return f"gate: quality.slot_groups.{group} names unknown steps: {', '.join(unknown)}"
        for step in steps:
            other = group_of.setdefault(step, group)
            if other != group:
                return f"gate: quality.slot_groups names {step} in {other} and in {group}"
    return None


def slot_resource(entry: str) -> str:
    match = SLOT_NAME.fullmatch(Path(entry).name)
    return match.group(1) if match else Path(entry).name


def held_resources(text: str) -> frozenset[str]:
    """Return the counted resources that `BAUKIT_HEAVY_SLOT_HELD` names a slot of."""
    return frozenset(slot_resource(entry) for entry in text.replace(",", " ").split())


@dataclass(frozen=True)
class Loans:
    """Slots that a step may use although its gate holds them already. `borrow` puts what gives the
    slot back on the stack and returns the slot, or None when it is in use."""

    borrow: Callable[[str, ExitStack], Path | None]
    preferred: bool


@dataclass
class GroupSlot:
    descriptor: int
    path: Path
    users: int = 0


class SlotLeases:
    """Counted resources as `<resource>.slot-<n>.lock` files under one machine-wide directory.

    A holder takes one slot with non-blocking flock and keeps it until its step ends, so the
    kernel frees the slot of a holder that dies. Resources the caller already holds a slot of,
    named in `BAUKIT_HEAVY_SLOT_HELD`, are not leased again. Whoever needs several slots takes
    all of them at once, so nobody waits for a slot while it keeps another one from its holder.
    """

    def __init__(
        self,
        directory: Path,
        held: frozenset[str] = frozenset(),
        wait_seconds: float = SLOT_WAIT_SECONDS,
    ):
        self.directory = directory
        self.held = held
        self.wait_seconds = wait_seconds
        self.group_slots: dict[tuple[str, str], GroupSlot] = {}
        self.guard = threading.Lock()

    @classmethod
    def from_environment(cls, environment: Mapping[str, str]) -> SlotLeases | None:
        directory = environment.get(HEAVY_SLOT_DIR_ENV)
        if not directory:
            return None
        return cls(
            Path(directory),
            held_resources(environment.get(HEAVY_SLOT_HELD_ENV, "")),
            float(environment.get(SLOT_WAIT_ENV) or SLOT_WAIT_SECONDS),
        )

    def slot(self, resource: str, number: int) -> Path:
        return self.directory / f"{resource}.slot-{number}.lock"

    def try_take(self, rule: CountedRule) -> tuple[int, Path] | None:
        for number in range(1, rule.capacity + 1):
            path = self.slot(rule.name, number)
            descriptor = open_locked(path)
            try:
                fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                os.close(descriptor)
                continue
            write_holder(descriptor, {"state_dir": str(Path.cwd()), "pid": str(os.getpid())})
            return descriptor, path
        return None

    def try_take_each(self, rules: list[CountedRule]) -> dict[str, tuple[int, Path]] | None:
        """Take one slot of each resource that the caller does not hold, or none at all."""
        slots: dict[str, tuple[int, Path]] = {}
        for rule in rules:
            if rule.name in self.held:
                continue
            taken = self.try_take(rule)
            if taken is None:
                close_slots(slots)
                return None
            slots[rule.name] = taken
        return slots

    def take(self, rule: CountedRule, stack: ExitStack) -> Path | None:
        if rule.group is not None:
            return self.join_group((rule.name, rule.group), rule, stack)
        taken = self.try_take(rule)
        if taken is None:
            return None
        descriptor, path = taken
        stack.callback(os.close, descriptor)
        return path

    def join_group(self, key: tuple[str, str], rule: CountedRule, stack: ExitStack) -> Path | None:
        """Use the slot the group holds, or take one for it. The last step to end frees it."""
        with self.guard:
            slot = self.group_slots.get(key)
            if slot is None:
                taken = self.try_take(rule)
                if taken is None:
                    return None
                slot = self.group_slots[key] = GroupSlot(*taken)
            slot.users += 1
            stack.callback(self.leave_group, key)
            return slot.path

    def leave_group(self, key: tuple[str, str]) -> None:
        with self.guard:
            slot = self.group_slots[key]
            slot.users -= 1
            if slot.users == 0:
                del self.group_slots[key]
                os.close(slot.descriptor)

    def find(self, rule: CountedRule, stack: ExitStack, loans: Loans | None) -> Path | None:
        if loans is not None and loans.preferred and (path := loans.borrow(rule.name, stack)):
            return path
        if path := self.take(rule, stack):
            return path
        return loans.borrow(rule.name, stack) if loans is not None else None

    def try_hold(
        self, rules: list[CountedRule], loans: Loans | None
    ) -> tuple[ExitStack, dict[str, Path | None]] | None:
        """Take or borrow one slot of each resource, or none at all."""
        with ExitStack() as stack:
            paths: dict[str, Path | None] = {}
            for rule in rules:
                paths[rule.name] = None
                if rule.name not in self.held:
                    paths[rule.name] = self.find(rule, stack, loans)
                    if paths[rule.name] is None:
                        return None
            return stack.pop_all(), paths
        return None

    def holders(self, rules: list[CountedRule]) -> dict[str, str]:
        """Who holds the slots of each resource that has no free one."""
        return {
            rule.name: ", ".join(
                describe_holder(live_holder(self.slot(rule.name, number)))
                for number in range(1, rule.capacity + 1)
            )
            for rule in rules
            if rule.name not in self.held and self.free(rule) == 0
        }

    def free(self, rule: CountedRule) -> int:
        free = 0
        for number in range(1, rule.capacity + 1):
            descriptor = open_locked(self.slot(rule.name, number))
            try:
                fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
                free += 1
            except BlockingIOError:
                pass
            finally:
                os.close(descriptor)
        return free

    @contextmanager
    def hold(
        self,
        rules: list[CountedRule],
        loans: Loans | None = None,
        cancelled: Callable[[], bool] = lambda: False,
    ) -> Iterator[list[Lease]]:
        """Lease one slot of each resource until the block ends. Raises SlotWaitError when the
        same holders keep them for too long, or once `cancelled` says so."""
        started = time.monotonic()
        wait = HolderWait(self.wait_seconds)
        while (taken := self.try_hold(rules, loans)) is None:
            holders = self.holders(rules)
            if cancelled():
                raise SlotWaitError("interrupted")
            named = "; ".join(f"{name} slot, held by {who}" for name, who in holders.items())
            if holders and wait.outlasts(holders):
                raise SlotWaitError(
                    f"no free {named}, after {self.wait_seconds:g} s; "
                    f"stop them or raise {SLOT_WAIT_ENV}"
                )
            if holders and wait.is_news(named):
                print(f"Waiting for a free {named}", flush=True)
            time.sleep(LEASE_POLL_SECONDS)
        stack, paths = taken
        seconds = round(time.monotonic() - started)
        with stack:
            yield [
                Lease(name, path, seconds if path is not None else 0)
                for name, path in paths.items()
            ]


class SlotWaitError(Exception):
    """Counted slots did not get free in time."""


def write_holder(descriptor: int, holder: dict[str, str]) -> None:
    """Name the holder in the lock file it just locked."""
    started = Process.of(int(holder["pid"])).started or ""
    os.ftruncate(descriptor, 0)
    os.pwrite(descriptor, json.dumps({**holder, "started": started}).encode(), 0)


def live_holder(path: Path) -> dict[str, str]:
    """What the lock file says about its holder, or nothing when that process ended."""
    try:
        holder = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    if not isinstance(holder, dict):
        return {}
    pid = str(holder.get("keeper") or holder.get("pid") or "")
    alive = pid.isdigit() and Process(int(pid), holder.get("started")).alive()
    return holder if alive else {}


def describe_holder(holder: dict[str, str]) -> str:
    if not holder:
        return "another project"
    command = f", run {described_command(holder)}" if holder.get("command") else ""
    pid = holder.get("keeper") or holder.get("pid")
    return f"{holder.get('state_dir', 'another project')} (pid {pid}{command})"


def described_command(holder: dict[str, str]) -> str:
    command = holder["command"]
    return f"'{command}'{' there' if command == MANUAL_STOP else ''}"


def close_slots(slots: dict[str, tuple[int, Path]]) -> None:
    for descriptor, _ in slots.values():
        os.close(descriptor)


class EmulatorHostLock:
    """The lock file that android-host-lock.py takes for emulators outside a gate."""

    def __init__(self, path: Path, project: Path, state_dir: Path, wait_seconds: float):
        self.path = path
        self.project = project
        self.state_dir = state_dir
        self.wait_seconds = wait_seconds

    @classmethod
    def from_environment(cls, environment: Mapping[str, str]) -> EmulatorHostLock | None:
        """None inside a step of another gate, which already decided about the lock."""
        if environment.get(EMULATOR_HOST_ENV):
            return None
        cache = environment.get("XDG_CACHE_HOME") or Path.home() / ".cache"
        project = Path.cwd()
        return cls(
            Path(cache, "baukit", f"{EMULATOR_HOST}.lock"),
            project,
            Path(environment.get(QA_STATE_DIR_ENV) or project / "mobile/.qa"),
            float(environment.get(EMULATOR_HOST_WAIT_ENV) or EMULATOR_HOST_WAIT_SECONDS),
        )

    def try_take(self) -> int | None:
        descriptor = open_locked(self.path)
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            os.close(descriptor)
            return None
        return descriptor

    def holder(self) -> dict[str, str]:
        return live_holder(self.path)

    def held_by_own_session(self) -> bool:
        """Whether emulators that this project started outside a gate hold the lock."""
        holder = self.holder()
        state_dir = holder.get("state_dir")
        if "pid" not in holder or not state_dir:
            return False
        return Path(state_dir).resolve() == self.state_dir.resolve()


class HolderWait:
    """How long one holder has kept a step waiting. A new holder starts
    the time again, so a queue of gates never adds up to the limit."""

    def __init__(self, limit: float):
        self.limit = limit
        self.holder: dict[str, str] | None = None
        self.since = 0.0
        self.announced: dict[str, float] = {}

    def outlasts(self, holder: dict[str, str]) -> bool:
        now = time.monotonic()
        if holder != self.holder:
            self.holder, self.since = holder, now
        return now - self.since >= self.limit

    def is_news(self, message: str) -> bool:
        """Whether to print the message: at first, and again after every few minutes."""
        now = time.monotonic()
        if now - self.announced.get(message, -EMULATOR_WAIT_NOTICE_SECONDS) < (
            EMULATOR_WAIT_NOTICE_SECONDS
        ):
            return False
        self.announced[message] = now
        return True


class SpanEntry(Enum):
    """The result of a try to enter the span: in it, or what is in the way."""

    ENTERED = "entered"
    OWN_STEPS = "own steps"
    SLOTS = "slots"
    HOST = "host"


class EmulatorSpan:
    """The gate's hold on the emulator host lock and its slots, from the step that starts emulators
    to the step that stops them. Steps between the two join it, and no other step does. A keeper
    process holds the lock and frees it only once the emulators are gone."""

    def __init__(
        self,
        lock: EmulatorHostLock,
        steps: frozenset[str],
        start_keeper: Callable[[int, list[int]], Keeper],
    ):
        self.lock = lock
        self.steps = steps
        self.start_keeper = start_keeper
        self.modes: dict[str, str] = {}
        self.guard = threading.Lock()
        self.closing = threading.Lock()
        self.keeper: Keeper | None = None
        self.failure = ""
        self.starter = ""
        self.last = ""
        self.ended = False
        self.users: set[str] = set()
        self.slots: dict[str, tuple[int, Path]] = {}
        self.lent: set[str] = set()
        self.waiting: set[str] = set()

    def enter(
        self,
        step: str,
        last: str,
        joins: Callable[[str, str], bool],
        take_slots: Callable[[], dict[str, tuple[int, Path]] | None] = dict,
    ) -> SpanEntry:
        """Join the open span or open one, without waiting. A failed try leaves nothing held."""
        with self.guard:
            if self.keeper is None:
                slots = take_slots()
                if slots is None:
                    return SpanEntry.SLOTS
                descriptor = self.lock.try_take()
                if descriptor is None:
                    close_slots(slots)
                    return SpanEntry.HOST
                self.keeper = self.start_keeper(descriptor, [slot for slot, _ in slots.values()])
                self.slots = slots
                self.starter, self.last, self.ended = step, last, False
            elif self.ended or not joins(self.starter, self.last):
                return SpanEntry.OWN_STEPS
            self.users.add(step)
            return SpanEntry.ENTERED

    def borrow(self, resource: str, stack: ExitStack) -> Path | None:
        """Lend the span's slot to one step at a time. The copied descriptor keeps the slot locked
        until that step ends, also when the span ends before."""
        with self.guard:
            if resource not in self.slots or resource in self.lent:
                return None
            descriptor, path = self.slots[resource]
            self.lent.add(resource)
            stack.callback(self.take_back, resource, os.dup(descriptor))
            return path

    def take_back(self, resource: str, descriptor: int) -> None:
        with self.guard:
            os.close(descriptor)
            self.lent.discard(resource)

    def keeper_of(self, step: str) -> Keeper | None:
        """The keeper that has to know the processes of this step."""
        with self.guard:
            return self.keeper if step in self.users else None

    def leave(self, step: str) -> None:
        with self.guard:
            self.users.discard(step)

    def end(self, starter: str) -> Keeper | None:
        """Let no step join the span of this starter anymore. Returns what to close, unless a step
        still runs in it."""
        with self.guard:
            if self.keeper is None or self.starter != starter:
                return None
            self.ended = True
            return None if self.users else self.keeper

    def is_open(self) -> bool:
        with self.guard:
            return self.keeper is not None

    def close(self, keeper: Keeper | None, cut_short: Callable[[], bool] = never) -> None:
        """Wait until the emulators of this keeper are gone or `cut_short` says to leave that to it.
        Closing it twice is harmless."""
        with self.closing:
            if keeper is None or keeper is not self.keeper:
                return
            self.failure = keeper.finish(cut_short) or self.failure
            with self.guard:
                self.keeper = None
                close_slots(self.slots)
                self.slots = {}


def held_environment(environment: Mapping[str, str], waits: list) -> dict[str, str]:
    """Return the environment with the leased slots among `waits` added to
    `BAUKIT_HEAVY_SLOT_HELD`."""
    slots = [str(wait.slot) for wait in waits if isinstance(wait, Lease) and wait.slot is not None]
    current = environment.get(HEAVY_SLOT_HELD_ENV, "").split()
    updated = dict(environment)
    if slots:
        updated[HEAVY_SLOT_HELD_ENV] = " ".join([*current, *slots])
    return updated


def run_forwarding_signals(command: list[str], environment: dict[str, str]) -> int:
    process = start_process(command, env=environment)
    for number in FORWARDED_SIGNALS:
        signal.signal(number, lambda received, _frame: process.send_signal(received))
    code = process.wait()
    return SIGNAL_EXIT_BASE - code if code < 0 else code


def lease_command(resource: str, command: list[str], environment: dict[str, str]) -> int:
    """Run a command while it holds one slot of a counted resource."""
    rules = [rule for rule in counted_map({}, environment) if rule.name == resource]
    if not rules:
        print(f"gate_locks: {resource} is not a counted resource", file=sys.stderr)
        return USAGE_EXIT
    leases = SlotLeases.from_environment(environment)
    if leases is None or resource in leases.held:
        return run_forwarding_signals(command, environment)
    try:
        with leases.hold(rules) as taken:
            return run_forwarding_signals(command, held_environment(environment, taken))
    except (SlotWaitError, LockBusyError) as error:
        print(f"gate_locks: {error}", file=sys.stderr)
        return 1


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Lease counted gate resources.")
    commands = parser.add_subparsers(dest="command", required=True)
    lease = commands.add_parser("lease", help="run COMMAND while it holds a slot of RESOURCE")
    lease.add_argument("resource")
    lease.add_argument("argv", nargs=argparse.REMAINDER)
    holds = commands.add_parser("holds", help="exit 0 when BAUKIT_HEAVY_SLOT_HELD names RESOURCE")
    holds.add_argument("resource")
    arguments = parser.parse_args(argv)
    environment = dict(os.environ)
    if arguments.command == "holds":
        held = held_resources(environment.get(HEAVY_SLOT_HELD_ENV, ""))
        return 0 if arguments.resource in held else 1
    command = arguments.argv[1:] if arguments.argv[:1] == ["--"] else arguments.argv
    if not command:
        parser.error("lease needs a command after --")
    return lease_command(arguments.resource, command, environment)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
