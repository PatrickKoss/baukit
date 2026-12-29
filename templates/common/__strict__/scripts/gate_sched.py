"""Scheduling inputs for gate.py: step history, start order, step costs and the jobserver.

`step-seconds.txt` keeps the last `HISTORY_RUNS` passed times of every step; the median is
the step's expected time. Waiting heavy steps take cores in order of the time left from their
start: their own median plus the longest chain of medians of the steps that start after them.
A step whose minimum does not fit yet lets a lower one that fits fill the gap until the top
waiter has waited `STARVATION_SECONDS`. Cores are held back for a step that needs several at once
as soon as nothing longer than `SHORT_STEP_SECONDS` is left before it. Until it asks for them, steps
that take no longer than that may use them. `[quality.step_costs]` charges work that runs outside
the step's own workers (Docker, k3d, emulators, Gradle, TLC): its cores are a debt taken once
the workers' share fits, and its memory counts against `MemAvailable` at admission for its
first `MEMORY_RAMP_SECONDS`: a k3d cluster or an emulator takes that long to grow to its size,
and after it MemAvailable shows the memory.
`quality.jobserver = true` shares one GNU make jobserver FIFO between every cargo process
the gate starts.
"""

from __future__ import annotations

import contextlib
import functools
import os
import statistics
import tempfile
import threading
import time
from collections.abc import Callable, Collection, Iterable, Iterator, Mapping
from dataclasses import dataclass, field
from pathlib import Path

from gate_processes import never

HISTORY_RUNS = 5
STARVATION_SECONDS = 60
SHORT_STEP_SECONDS = 120
COST_KEYS = ("cores", "memory_gb")
KIB_PER_GIB = 1024 * 1024
MEMORY_RAMP_SECONDS = 300
JOBSERVER_ENV = "BAUKIT_GATE_JOBSERVER"
JOBSERVER_TOKEN = b"+"
JOBSERVER_JOBS_VARIABLE = "CARGO_BUILD_JOBS"


def parse_history(text: str) -> dict[str, list[int]]:
    history: dict[str, list[int]] = {}
    for line in text.splitlines():
        name, *values = line.split() or [""]
        runs = [int(value) for value in values if value.isdecimal() and int(value) > 0]
        if name and values and len(runs) == len(values):
            history[name] = runs[-HISTORY_RUNS:]
    return history


def render_history(history: dict[str, list[int]]) -> str:
    return "".join(f"{name} {' '.join(map(str, runs))}\n" for name, runs in history.items())


def add_run(history: dict[str, list[int]], name: str, seconds: int) -> None:
    history[name] = [*history.get(name, []), max(1, seconds)][-HISTORY_RUNS:]


def merge_history(
    shared: dict[str, list[int]], local: dict[str, list[int]]
) -> dict[str, list[int]]:
    """The shared runs of every step, and the local runs of steps the shared file lacks."""
    return {**local, **shared}


def median_seconds(runs: list[int]) -> int:
    return round(statistics.median(runs)) if runs else 0


def remaining_seconds(
    name: str, before: Mapping[str, Iterable[str]], expected: Mapping[str, int]
) -> int:
    """The median of `name` plus the longest chain of medians among the steps that start after
    it: the rest of its lane and the steps of other lanes that wait for it. 0 when `name` has
    no history; later steps without history add nothing."""
    if name not in expected:
        return 0
    after: dict[str, list[str]] = {}
    for step, earlier in before.items():
        for dependency in earlier:
            after.setdefault(dependency, []).append(step)

    @functools.cache
    def chain(step: str) -> int:
        return expected.get(step, 0) + max(
            (chain(later) for later in after.get(step, ())), default=0
        )

    return chain(name)


def seconds_before(
    name: str,
    before: Mapping[str, Iterable[str]],
    expected: Mapping[str, int],
    done: Collection[str],
) -> int | None:
    """The longest chain of medians among the open steps that `name` starts after, or None when
    one of them has no history."""
    longest = 0
    for earlier in before.get(name, ()):
        if earlier in done:
            continue
        chain = seconds_before(earlier, before, expected, done)
        if chain is None or earlier not in expected:
            return None
        longest = max(longest, chain + expected[earlier])
    return longest


def is_short(name: str, expected: Mapping[str, int]) -> bool:
    return 0 < expected.get(name, 0) <= SHORT_STEP_SECONDS


@dataclass(frozen=True)
class Priority:
    """More expected time left first; among equals, the earlier lane. `left` tells whether the
    step stopped waiting here because it runs on another host."""

    seconds: int = 0
    lane_order: int = 0
    left: Callable[[], bool] = field(default=never, compare=False)

    def key(self) -> tuple[int, int]:
        return (self.seconds, -self.lane_order)


@dataclass
class Waiter:
    priority: Priority
    ticket: int
    fits: bool = False
    held: bool = False
    check: Callable[[], bool] | None = None
    check_held: Callable[[], bool] | None = None
    joined: float = 0.0

    def fits_now(self) -> bool:
        return self.check() if self.check is not None else self.fits

    def held_now(self) -> bool:
        """Whether enough cores are free and only those held for other steps keep it waiting."""
        return self.check_held() if self.check_held is not None else self.held

    def rank(self) -> tuple[int, int, int]:
        return (*self.priority.key(), -self.ticket)


class StartOrder:
    """Waiting steps in priority order. A waiter takes cores when no waiter ranked above it
    fits too. A waiter with a `check` answers when asked, under the caller's lock; one
    without reports its fit as it polls."""

    def __init__(self, clock: Callable[[], float] = time.monotonic) -> None:
        self.waiters: dict[int, Waiter] = {}
        self.tickets = 0
        self.guard = threading.Lock()
        self.clock = clock

    def join(
        self,
        priority: Priority,
        check: Callable[[], bool] | None = None,
        check_held: Callable[[], bool] | None = None,
    ) -> int:
        with self.guard:
            self.tickets += 1
            self.waiters[self.tickets] = Waiter(
                priority,
                self.tickets,
                check=check,
                check_held=check_held,
                joined=self.clock(),
            )
            return self.tickets

    def left(self, ticket: int) -> bool:
        with self.guard:
            waiter = self.waiters.get(ticket)
        return waiter is not None and waiter.priority.left()

    def leave(self, ticket: int) -> None:
        with self.guard:
            self.waiters.pop(ticket, None)

    def report(self, ticket: int, fits: bool, *, held: bool = False) -> bool:
        """Record whether the waiter fits; True when that changed."""
        with self.guard:
            waiter = self.waiters.get(ticket)
            if waiter is None:
                return False
            waiter.held = held
            if waiter.fits == fits:
                return False
            waiter.fits = fits
            return True

    def turn(self, ticket: int) -> bool:
        with self.guard:
            own = self.waiters.get(ticket)
            if own is None:
                return True
            if self.starving(own):
                return False
            return not any(
                other.rank() > own.rank() and other.fits_now()
                for other in self.waiters.values()
                if other.ticket != ticket
            )

    def starving(self, own: Waiter) -> bool:
        """True when the top waiter has waited past `STARVATION_SECONDS` without fitting:
        no other waiter starts until it does, so freed cores collect for it. A top waiter that
        only held cores keep back stops nobody, or the step they are held for never starts."""
        top = max(self.waiters.values(), key=Waiter.rank)
        if top is own or self.clock() - top.joined < STARVATION_SECONDS:
            return False
        return not top.fits_now() and not top.held_now()


@dataclass(frozen=True)
class StepCost:
    cores: int = 0
    memory_gb: int = 0

    @property
    def memory_kib(self) -> int:
        return self.memory_gb * KIB_PER_GIB


def ramping_memory(running: Iterable[tuple[int, float]], now: float) -> int:
    """Sum the memory costs of running steps that started within the ramp window."""
    return sum(kib for kib, started in running if now - started < MEMORY_RAMP_SECONDS)


def step_costs(settings: dict) -> dict[str, StepCost]:
    table = settings.get("quality", {}).get("step_costs", {})
    return {name: StepCost(**cost) for name, cost in table.items()}


def cost_error(name: str, cost: object) -> str | None:
    if not isinstance(cost, dict):
        return f"gate: quality.step_costs.{name} must be a table with cores and memory_gb"
    for key, value in cost.items():
        if key not in COST_KEYS:
            return f"gate: quality.step_costs.{name} names unknown key {key}"
        if isinstance(value, bool) or not isinstance(value, int) or value < 0:
            return (
                f"gate: quality.step_costs.{name}.{key} must be an integer of at least 0, "
                f"got {value!r}"
            )
    return None


def step_costs_error(settings: dict, steps: set[str], light: set[str]) -> str | None:
    table = settings.get("quality", {}).get("step_costs", {})
    if not isinstance(table, dict):
        return "gate: quality.step_costs must be a table of step names to cost tables"
    for name, cost in table.items():
        if name not in steps:
            return f"gate: quality.step_costs names unknown step {name}"
        if name in light:
            return f"gate: quality.step_costs.{name} is a light step, which draws no cores"
        if error := cost_error(name, cost):
            return error
    return None


def jobserver_enabled(settings: dict, environment: dict[str, str]) -> bool:
    configured = environment.get(JOBSERVER_ENV)
    if configured in ("on", "off"):
        return configured == "on"
    return settings.get("quality", {}).get("jobserver", False) is True


def jobserver_error(settings: dict) -> str | None:
    value = settings.get("quality", {}).get("jobserver", False)
    if isinstance(value, bool):
        return None
    return f"gate: quality.jobserver must be true or false, got {value!r}"


def jobserver_environment(environment: dict[str, str], fifo: Path, tokens: int) -> None:
    """Point make and cargo at the FIFO; cargo then takes a token per job past its first."""
    jobs = tokens + 1
    environment["MAKEFLAGS"] = f"-j{jobs} --jobserver-auth=fifo:{fifo}"
    environment["CARGO_MAKEFLAGS"] = environment["MAKEFLAGS"]
    environment[JOBSERVER_JOBS_VARIABLE] = str(jobs)


@contextlib.contextmanager
def jobserver(tokens: int, directory: Path | None = None) -> Iterator[Path]:
    """Create a FIFO that holds `tokens` job tokens and keep it open while the gate runs,
    so a client that dies with tokens in hand cannot close the pool."""
    scratch = Path(tempfile.mkdtemp(prefix="gate-jobserver-", dir=directory))
    fifo = scratch / "fifo"
    os.mkfifo(fifo, 0o600)
    descriptor = os.open(fifo, os.O_RDWR | os.O_CLOEXEC)
    try:
        os.write(descriptor, JOBSERVER_TOKEN * max(0, tokens))
        yield fifo
    finally:
        os.close(descriptor)
        fifo.unlink(missing_ok=True)
        scratch.rmdir()
