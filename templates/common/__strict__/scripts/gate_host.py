"""Host pressure samples taken while a gate runs.

`HostProbe` reads one sample from a `/proc` root: the 1-minute load against the usable cores,
the runnable count, `MemAvailable`, PSI `some avg10` for cpu, memory and io where the kernel
has `/proc/pressure`, and the five processes that used the most CPU since the last sample (or
since the probe started).
`HostSampler` takes a sample every interval in a thread, appends it to a log, and answers which
sample was worst while a step ran.
"""

from __future__ import annotations

import os
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path

PROC_ROOT_ENV = "BAUKIT_GATE_HOST_PROC"
INTERVAL_ENV = "BAUKIT_GATE_HOST_SAMPLE_SECONDS"
DEFAULT_INTERVAL_SECONDS = 15.0
SLEEP_SLICE_SECONDS = 0.2
TOP_PROCESSES = 5
PSI_RESOURCES = ("cpu", "memory", "io")
KIB_PER_GIB = 1024 * 1024
PERCENT = 100
MINIMUM_ELAPSED_SECONDS = 0.001
STAT_UTIME_FIELD = 11
STAT_STIME_FIELD = 12
LOADAVG_RUNNABLE_FIELD = 3


@dataclass(frozen=True)
class ProcessUse:
    pid: int
    name: str
    cpu_percent: float


@dataclass(frozen=True)
class HostSample:
    at: float
    load1: float
    cores: int
    runnable: int
    mem_available_kib: int | None
    psi: dict[str, float] = field(default_factory=dict)
    top: tuple[ProcessUse, ...] = ()

    @property
    def load_ratio(self) -> float:
        return self.load1 / max(1, self.cores)

    def severity(self) -> tuple[float, float]:
        return self.load_ratio, max(self.psi.values(), default=0.0)

    def describe(self) -> str:
        parts = [f"load {self.load1:.2f}/{self.cores}", f"runnable {self.runnable}"]
        if self.mem_available_kib is not None:
            parts.append(f"MemAvailable {self.mem_available_kib / KIB_PER_GIB:.1f} GiB")
        if self.psi:
            parts.append(
                "psi some avg10 "
                + " ".join(f"{name} {value:.2f}" for name, value in self.psi.items())
            )
        if self.top:
            parts.append(
                "top "
                + ", ".join(f"{use.name}[{use.pid}] {use.cpu_percent:.0f}%" for use in self.top)
            )
        return ", ".join(parts)

    def log_line(self) -> str:
        stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(self.at))
        return f"{stamp} {self.describe()}\n"


def usable_cores() -> int:
    try:
        return len(os.sched_getaffinity(0))
    except (AttributeError, OSError):
        return os.cpu_count() or 1


def read_text(path: Path) -> str | None:
    try:
        return path.read_text()
    except OSError:
        return None


def parse_loadavg(text: str) -> tuple[float, int]:
    fields = text.split()
    runnable = fields[LOADAVG_RUNNABLE_FIELD].split("/")[0]
    return float(fields[0]), int(runnable)


def parse_mem_available(text: str) -> int | None:
    for line in text.splitlines():
        if line.startswith("MemAvailable:"):
            return int(line.split()[1])
    return None


def parse_psi_some_avg10(text: str) -> float | None:
    for line in text.splitlines():
        words = line.split()
        if words and words[0] == "some":
            for word in words[1:]:
                key, _, value = word.partition("=")
                if key == "avg10":
                    return float(value)
    return None


def parse_stat(text: str) -> tuple[str, int] | None:
    """Return a process's name and its user plus system CPU ticks."""
    opening, closing = text.find("("), text.rfind(")")
    if opening < 0 or closing < opening:
        return None
    fields = text[closing + 1 :].split()
    if len(fields) <= STAT_STIME_FIELD:
        return None
    return text[opening + 1 : closing], int(fields[STAT_UTIME_FIELD]) + int(
        fields[STAT_STIME_FIELD]
    )


class HostProbe:
    """Reads samples from a `/proc` root and remembers CPU ticks between them."""

    def __init__(
        self,
        root: Path = Path("/proc"),
        cores: int | None = None,
        clock: Callable[[], float] = time.time,
        ticks_per_second: int | None = None,
    ):
        self.root = root
        self.cores = cores or usable_cores()
        self.clock = clock
        self.ticks_per_second = ticks_per_second or os.sysconf("SC_CLK_TCK")
        self.previous_ticks: dict[int, int] = {}
        self.previous_at = 0.0
        self.prime()

    def psi(self) -> dict[str, float]:
        found = {}
        for name in PSI_RESOURCES:
            text = read_text(self.root / "pressure" / name)
            value = parse_psi_some_avg10(text) if text else None
            if value is not None:
                found[name] = value
        return found

    def process_ticks(self) -> dict[int, tuple[str, int]]:
        ticks = {}
        for entry in self.root.iterdir() if self.root.is_dir() else ():
            if not entry.name.isdigit():
                continue
            text = read_text(entry / "stat")
            parsed = parse_stat(text) if text else None
            if parsed is not None:
                ticks[int(entry.name)] = parsed
        return ticks

    def prime(self) -> None:
        self.previous_ticks = {pid: ticks for pid, (_, ticks) in self.process_ticks().items()}
        self.previous_at = self.clock()

    def top_processes(self, now: float) -> tuple[ProcessUse, ...]:
        current = self.process_ticks()
        elapsed = max(now - self.previous_at, MINIMUM_ELAPSED_SECONDS)
        seconds = elapsed * self.ticks_per_second
        uses = [
            ProcessUse(pid, name, (ticks - self.previous_ticks.get(pid, 0)) / seconds * PERCENT)
            for pid, (name, ticks) in current.items()
        ]
        self.previous_ticks = {pid: ticks for pid, (_, ticks) in current.items()}
        self.previous_at = now
        uses.sort(key=lambda use: (-use.cpu_percent, use.pid))
        return tuple(uses[:TOP_PROCESSES])

    def sample(self) -> HostSample | None:
        loadavg = read_text(self.root / "loadavg")
        if loadavg is None:
            return None
        load1, runnable = parse_loadavg(loadavg)
        meminfo = read_text(self.root / "meminfo")
        now = self.clock()
        return HostSample(
            at=now,
            load1=load1,
            cores=self.cores,
            runnable=runnable,
            mem_available_kib=parse_mem_available(meminfo) if meminfo else None,
            psi=self.psi(),
            top=self.top_processes(now),
        )


class HostSampler:
    """Samples the host every interval in a daemon thread and appends each sample to a log."""

    def __init__(self, probe: HostProbe, log: Path, interval: float = DEFAULT_INTERVAL_SECONDS):
        self.probe = probe
        self.log = log
        self.interval = interval
        self.samples: list[HostSample] = []
        self.guard = threading.Lock()
        self.stopped = threading.Event()
        self.thread = threading.Thread(target=self.loop, name="host-sampler", daemon=True)

    @classmethod
    def from_environment(cls, environment: dict[str, str], log: Path) -> HostSampler:
        root = Path(environment.get(PROC_ROOT_ENV) or "/proc")
        interval = float(environment.get(INTERVAL_ENV) or DEFAULT_INTERVAL_SECONDS)
        return cls(HostProbe(root), log, interval)

    def start(self) -> None:
        self.log.write_text("")
        self.thread.start()

    def stop(self) -> None:
        self.stopped.set()
        while self.thread.is_alive():
            time.sleep(SLEEP_SLICE_SECONDS / 4)

    def take(self) -> HostSample | None:
        with self.guard:
            try:
                sample = self.probe.sample()
            except (OSError, ValueError, IndexError):
                return None
            if sample is None:
                return None
            self.samples.append(sample)
            with self.log.open("a") as output:
                output.write(sample.log_line())
            return sample

    def loop(self) -> None:
        # Event.wait follows the wall clock on Pythons without sem_clockwait; sleep in slices.
        while not self.stopped.is_set():
            self.take()
            deadline = time.monotonic() + self.interval
            while not self.stopped.is_set() and time.monotonic() < deadline:
                time.sleep(min(SLEEP_SLICE_SECONDS, max(0.0, deadline - time.monotonic())))

    def worst_since(self, started: float) -> HostSample | None:
        """Return the worst sample taken at or after `started` (wall time), sampling now if
        none was."""
        with self.guard:
            window = [sample for sample in self.samples if sample.at >= started]
        if not window:
            latest = self.take()
            window = [latest] if latest is not None else []
        return max(window, key=HostSample.severity, default=None)
