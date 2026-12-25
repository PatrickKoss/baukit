"""Admit heavy steps only while the host has room for them.

Before a heavy step leases a counted resource or draws cores, `Admission.admit` takes fresh
host samples until the 1-minute load per core, the runnable count per core, `MemAvailable` as a
share of `MemTotal` and PSI `some avg10` (where `/proc/pressure` exists) all sit inside the
limits from `[quality.admission]`, tightened by `band`.

Hysteresis: an admission writes the wall time into a shared stamp file under an `flock`. Any
admission within `settle_seconds` of that stamp waits out the rest of the window plus a random
jitter and then samples again, so two gates that read the same good sample cannot both start.
A quiet host, with every value inside half of its admission limit, skips the settle window:
steps that start together there cannot push it past a limit.
Past `max_wait_seconds` a step starts although the host is over its limits, and the result says
why. Such steps still claim the stamp, so steps that reach the limit together start one per
settle window.

`[quality.admission.quiet_steps]` gives a step a lower load limit of its own. The other limits,
the band and the maximum wait stay the same, and only that step waits for the lower load.
"""

from __future__ import annotations

import os
import secrets
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass, fields, replace
from pathlib import Path

from gate_host import PROC_ROOT_ENV, HostProbe, HostSample, read_text
from gate_processes import flock_within

ADMISSION_ENV = "BAUKIT_GATE_ADMISSION"
STAMP_NAME = "admission.stamp"
STAMP_DIR_ENVS = ("BAUKIT_HEAVY_SLOT_DIR", "BAUKIT_GATE_LOCK_DIR")
LOCK_MODE = 0o666
PERCENT = 100.0
SWITCH_KEY = "enabled"
QUIET_STEPS_KEY = "quiet_steps"
QUIET_SCALE = 0.5


@dataclass(frozen=True)
class AdmissionLimits:
    max_load_per_core: float = 1.5
    max_runnable_per_core: float = 2.0
    min_mem_available_percent: float = 15.0
    max_psi_some_avg10: float = 40.0
    band: float = 0.2
    settle_seconds: float = 30.0
    jitter_seconds: float = 10.0
    poll_seconds: float = 5.0
    max_wait_seconds: float = 600.0


LIMIT_KEYS = frozenset(item.name for item in fields(AdmissionLimits))


@dataclass(frozen=True)
class Admitted:
    waited: float
    forced: str = ""


def admission_table(settings: Mapping) -> object:
    return settings.get("quality", {}).get("admission", {})


def switch_error(value: object) -> str | None:
    if isinstance(value, bool):
        return None
    return f"gate: quality.admission.{SWITCH_KEY} must be true or false, got {value!r}"


def is_number(value: object) -> bool:
    return isinstance(value, int | float) and not isinstance(value, bool)


def value_error(key: str, value: object) -> str | None:
    if key == SWITCH_KEY:
        return switch_error(value)
    if key not in LIMIT_KEYS:
        return f"gate: quality.admission names unknown key {key}"
    if not is_number(value) or value < 0:
        return f"gate: quality.admission.{key} must be a number of at least 0, got {value!r}"
    if key == "band" and value >= 1:
        return "gate: quality.admission.band must be below 1"
    if key == "poll_seconds" and value <= 0:
        return "gate: quality.admission.poll_seconds must be above 0"
    return None


def admission_error(settings: Mapping) -> str | None:
    table = admission_table(settings)
    if not isinstance(table, dict):
        return "gate: quality.admission must be a table"
    values = {key: value for key, value in table.items() if key != QUIET_STEPS_KEY}
    return next(
        (error for key, value in values.items() if (error := value_error(key, value))), None
    )


def quiet_steps(settings: Mapping) -> dict[str, float]:
    """The highest load per core each declared step starts at."""
    return admission_table(settings).get(QUIET_STEPS_KEY, {})


def quiet_steps_error(settings: Mapping, steps: set[str], light: set[str]) -> str | None:
    table = quiet_steps(settings)
    if not isinstance(table, dict):
        return "gate: quality.admission.quiet_steps must be a table of step names to load per core"
    general = admission_table(settings).get("max_load_per_core", AdmissionLimits.max_load_per_core)
    for name, load in table.items():
        if name not in steps:
            return f"gate: quality.admission.quiet_steps names unknown step {name}"
        key = f"quality.admission.quiet_steps.{name}"
        if name in light:
            return f"gate: {key} is a light step, which skips admission"
        if not is_number(load) or not 0 < load < general:
            return f"gate: {key} must be above 0 and below {general:g}, got {load!r}"
    return None


def admission_limits(settings: Mapping) -> AdmissionLimits | None:
    table = dict(admission_table(settings))
    table.pop(QUIET_STEPS_KEY, None)
    if not table.pop(SWITCH_KEY, True):
        return None
    return AdmissionLimits(**{key: float(value) for key, value in table.items()})


def parse_mem_total(text: str) -> int | None:
    for line in text.splitlines():
        if line.startswith("MemTotal:"):
            return int(line.split()[1])
    return None


def pressure_reasons(
    sample: HostSample,
    mem_total_kib: int | None,
    limits: AdmissionLimits,
    scale: float = 1.0,
    reserved_kib: int = 0,
) -> list[str]:
    """Name every value outside its limit tightened by the band and then by `scale`.
    `reserved_kib` is memory that declared step costs will still take."""
    ceiling = (1 - limits.band) * scale
    reasons = []
    cores = max(1, sample.cores)
    if sample.load_ratio > limits.max_load_per_core * ceiling:
        reasons.append(f"load {sample.load_ratio:.2f} per core")
    if sample.runnable / cores > limits.max_runnable_per_core * ceiling:
        reasons.append(f"runnable {sample.runnable / cores:.2f} per core")
    if sample.mem_available_kib is not None and mem_total_kib:
        available = (sample.mem_available_kib - reserved_kib) / mem_total_kib * PERCENT
        if available < limits.min_mem_available_percent * (1 + limits.band) / scale:
            reasons.append(f"MemAvailable {available:.0f}%")
    for name, value in sample.psi.items():
        if value > limits.max_psi_some_avg10 * ceiling:
            reasons.append(f"psi {name} {value:.2f}")
    return reasons


class SettleStamp:
    """The wall time of the last admission on this host, read and written under an flock."""

    def __init__(self, path: Path, wall: Callable[[], float] = time.time):
        self.path = path
        self.wall = wall

    def claim(self, settle: float) -> float:
        """Write the stamp and return 0, or return the seconds left in the settle window."""
        self.path.parent.mkdir(parents=True, exist_ok=True)
        descriptor = os.open(self.path, os.O_RDWR | os.O_CREAT | os.O_CLOEXEC, LOCK_MODE)
        try:
            flock_within(descriptor, self.path)
            now = self.wall()
            since = now - self.read(descriptor)
            if 0 <= since < settle:
                return settle - since
            os.ftruncate(descriptor, 0)
            os.pwrite(descriptor, f"{now}\n".encode(), 0)
            return 0.0
        finally:
            os.close(descriptor)

    @staticmethod
    def read(descriptor: int) -> float:
        text = os.pread(descriptor, 64, 0).decode(errors="replace").strip()
        try:
            return float(text)
        except ValueError:
            return float("-inf")


def random_jitter(limit: float) -> float:
    return secrets.SystemRandom().uniform(0, limit)


@dataclass(frozen=True)
class Pacing:
    clock: Callable[[], float] = time.monotonic
    sleep: Callable[[float], None] = time.sleep
    jitter: Callable[[float], float] = random_jitter


class Admission:
    def __init__(
        self,
        probe: HostProbe,
        limits: AdmissionLimits,
        stamp: SettleStamp,
        pacing: Pacing | None = None,
        quiet: Mapping[str, float] | None = None,
    ):
        self.probe = probe
        self.limits = limits
        self.quiet_steps = quiet or {}
        self.stamp = stamp
        pacing = pacing or Pacing()
        self.clock = pacing.clock
        self.sleep = pacing.sleep
        self.jitter = pacing.jitter
        meminfo = read_text(probe.root / "meminfo")
        self.mem_total_kib = parse_mem_total(meminfo) if meminfo else None

    @classmethod
    def from_environment(
        cls,
        environment: Mapping[str, str],
        limits: AdmissionLimits | None,
        fallback: Path,
        quiet: Mapping[str, float] | None = None,
    ) -> Admission | None:
        if limits is None or environment.get(ADMISSION_ENV) == "off":
            return None
        root = Path(environment.get(PROC_ROOT_ENV) or "/proc")
        directory = next((environment[n] for n in STAMP_DIR_ENVS if environment.get(n)), None)
        stamp = SettleStamp(Path(directory or fallback) / STAMP_NAME)
        return cls(HostProbe(root), limits, stamp, quiet=quiet)

    def limits_of(self, step: str) -> AdmissionLimits:
        load = self.quiet_steps.get(step)
        return self.limits if load is None else replace(self.limits, max_load_per_core=load)

    def pressure(self, reserved_kib: int = 0, step: str = "") -> tuple[list[str], bool]:
        """Return the values over their limit and whether the host is quiet."""
        limits = self.limits_of(step)
        try:
            sample = self.probe.sample()
        except (OSError, ValueError, IndexError):
            return [], True
        if sample is None:
            return [], True
        reasons = pressure_reasons(sample, self.mem_total_kib, limits, 1.0, reserved_kib)
        quiet = not pressure_reasons(sample, self.mem_total_kib, limits, QUIET_SCALE, reserved_kib)
        return reasons, quiet

    def admit(
        self,
        on_wait: Callable[[list[str]], None] = lambda reasons: None,
        reserved_kib: int = 0,
        step: str = "",
    ) -> Admitted:
        """Wait for room; `reserved_kib` counts as already taken from MemAvailable, and a quiet
        `step` waits for its own load limit."""
        started = self.clock()
        deadline = started + self.limits.max_wait_seconds
        announced = False
        while True:
            reasons, quiet = self.pressure(reserved_kib, step)
            overdue = self.clock() >= deadline
            settle = 0.0 if quiet else self.limits.settle_seconds
            left = self.stamp.claim(settle) if overdue or not reasons else 0.0
            if not left and (overdue or not reasons):
                return Admitted(self.clock() - started, ", ".join(reasons))
            if reasons and not announced:
                on_wait(reasons)
                announced = True
            delay = left or self.limits.poll_seconds
            delay += self.jitter(self.limits.jitter_seconds)
            self.sleep(delay if overdue else max(0.0, min(delay, deadline - self.clock())))
