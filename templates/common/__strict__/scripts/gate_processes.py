"""Find, identify and end the processes of gate steps and those that hold a lock file."""

from __future__ import annotations

import contextlib
import fcntl
import os
import signal
import sys
import time
from collections.abc import Callable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import TextIO

from process_runner import run_process

POLL_SECONDS = 0.2
PROC = Path("/proc")
STAT_STATE = 0
STAT_START_TICKS = 19
ENDED_STATES = ("Z", "X")
LOCK_WAIT_SECONDS = 60.0
LOCK_POLL_SECONDS = 0.05


class WatchedOutput:
    """An output that reports the end of its reader, such as `tee`, and then goes on without one."""

    def __init__(self, stream: TextIO, on_lost: Callable[[], None]):
        self.stream = stream
        self.on_lost = on_lost

    def __getattr__(self, name: str) -> object:
        return getattr(self.stream, name)

    def write(self, text: str) -> int:
        with self.without_reader():
            self.stream.write(text)
        return len(text)

    def flush(self) -> None:
        with self.without_reader():
            self.stream.flush()

    @contextlib.contextmanager
    def without_reader(self) -> Iterator[None]:
        try:
            yield
        except BrokenPipeError:
            nowhere = os.open(os.devnull, os.O_WRONLY)
            os.dup2(nowhere, self.stream.fileno())
            os.close(nowhere)
            self.on_lost()


@contextlib.contextmanager
def watched_output(on_lost: Callable[[], None]) -> Iterator[None]:
    with (
        contextlib.redirect_stdout(WatchedOutput(sys.stdout, on_lost)),
        contextlib.redirect_stderr(WatchedOutput(sys.stderr, on_lost)),
    ):
        yield


class LockBusyError(Exception):
    """Another process keeps a lock file that everybody holds for a moment only."""


def flock_holders(path: Path) -> str:
    """The processes that hold a flock on the file, where the system lists open files. Its table of
    locks names the process that took the lock, which may have ended since."""
    pids = []
    with contextlib.suppress(OSError):
        status = path.stat()
        for descriptor in PROC.glob("[0-9]*/fd/*"):
            if holds_flock(descriptor, status):
                pids.append(int(descriptor.parts[-3]))
    named = [f"pid {pid} ({command_of(pid).strip()[:80]})" for pid in sorted(set(pids))]
    return ", ".join(named) or "another process"


def holds_flock(descriptor: Path, status: os.stat_result) -> bool:
    try:
        if not os.path.samestat(descriptor.stat(), status):
            return False
        table = descriptor.parent.with_name("fdinfo") / descriptor.name
        return " FLOCK " in " ".join(table.read_text(encoding="utf-8").split())
    except OSError:
        return False


def flock_within(descriptor: int, path: Path, seconds: float = LOCK_WAIT_SECONDS) -> None:
    deadline = time.monotonic() + seconds
    while True:
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            if time.monotonic() >= deadline:
                holders = flock_holders(path)
                message = f"{path} is still locked after {seconds:g} s, by {holders}"
                raise LockBusyError(message) from None
            time.sleep(LOCK_POLL_SECONDS)
        else:
            return


def command_of(pid: int) -> str:
    return run_process(
        ["ps", "-ww", "-o", "args=", "-p", str(pid)], capture_output=True, text=True
    ).stdout


def start_of(pid: int) -> str | None:
    """When the process started, or None once it ended. A reused pid has another start."""
    if (PROC / "self/stat").exists():
        try:
            stat = (PROC / str(pid) / "stat").read_text(encoding="utf-8", errors="replace")
        except OSError:
            return None
        fields = stat.rpartition(")")[2].split()
        state, started = fields[STAT_STATE], fields[STAT_START_TICKS]
    else:
        listing = run_process(
            ["ps", "-o", "stat=,lstart=", "-p", str(pid)], capture_output=True, text=True
        ).stdout
        state, _, started = listing.strip().partition(" ")
    return None if not state or state.startswith(ENDED_STATES) else started.strip()


@dataclass(frozen=True)
class Process:
    """A pid together with the start of its process, so that a reused pid is another process."""

    pid: int
    started: str | None

    @classmethod
    def of(cls, pid: int) -> Process:
        return cls(pid, start_of(pid))

    def alive(self) -> bool:
        return self.started is not None and start_of(self.pid) == self.started

    def signal(self, signum: int) -> None:
        if self.alive():
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.kill(self.pid, signum)


def live_processes() -> tuple[dict[int, int], dict[int, int]]:
    """Map each live, non-zombie pid to its parent pid and process group id."""
    listing = run_process(
        ["ps", "-A", "-o", "pid=,ppid=,pgid=,stat="], capture_output=True, text=True
    ).stdout
    parents = {}
    pgids = {}
    for line in listing.splitlines():
        pid, parent, pgid, state, *_ = [*line.split(), "", "", "", ""]
        if state and not state.startswith("Z"):
            pid_int = int(pid)
            parents[pid_int] = int(parent)
            pgids[pid_int] = int(pgid)
    return parents, pgids


def live_parents() -> dict[int, int]:
    """Map each live, non-zombie pid to its parent pid."""
    return live_processes()[0]


def tree_of(roots: list[int], parents: dict[int, int]) -> set[int]:
    tree = {root for root in roots if root in parents}
    grown = True
    while grown:
        children = {pid for pid, parent in parents.items() if parent in tree} - tree
        tree |= children
        grown = bool(children)
    return tree


def group_members(groups: set[int], pgids: dict[int, int]) -> set[int]:
    return {pid for pid, pgid in pgids.items() if pgid in groups}


def signal_groups(groups: set[int], signum: int) -> None:
    for pgid in groups:
        with contextlib.suppress(ProcessLookupError, PermissionError):
            os.killpg(pgid, signum)


def parents_first(pids: set[int], parents: dict[int, int]) -> list[int]:
    ordered: list[int] = []
    level = {pid for pid in pids if parents.get(pid) not in pids}
    while level:
        ordered.extend(sorted(level))
        level = {pid for pid in pids if parents.get(pid) in level}
    return ordered


def signal_all(pids: list[int], signum: int) -> None:
    for pid in pids:
        with contextlib.suppress(ProcessLookupError):
            os.kill(pid, signum)


@contextlib.contextmanager
def stopped(groups: set[int]) -> Iterator[None]:
    """Stop the process groups, so that no process forks away or reacts between two signals."""
    signal_groups(groups, signal.SIGSTOP)
    try:
        yield
    finally:
        signal_groups(groups, signal.SIGCONT)


def never() -> bool:
    return False


def end_process_trees(
    roots: list[int], grace: float, cut_short: Callable[[], bool] = never
) -> None:
    """SIGTERM every process under the roots and their process groups, then SIGKILL stragglers.

    A process that appears after the SIGTERM is the cleanup of a step, such as the `docker rm` of a
    trap, so it gets the whole grace. A shell gets its signal before its child: once the child is
    gone, the shell may exit without having run its trap. Each process gets one SIGTERM, because a
    second one kills a trap that put the default action back before it cleans up. The grace ends
    early once `cut_short` says so.
    """
    _, pgids = live_processes()
    groups = {root for root in roots if root in pgids.values() and root != os.getpgrp()}
    with stopped(groups):
        parents, pgids = live_processes()
        tree = tree_of(roots, parents) | group_members(groups, pgids)
        signal_all(parents_first(tree, parents), signal.SIGTERM)
    deadline = time.monotonic() + grace
    parents, pgids = live_processes()
    tree = tree_of(list(tree), parents) | group_members(groups, pgids)
    while tree and time.monotonic() < deadline and not cut_short():
        time.sleep(POLL_SECONDS)
        parents, pgids = live_processes()
        tree = tree_of(list(tree), parents) | group_members(groups, pgids)
    signal_groups(groups, signal.SIGKILL)
    signal_all(parents_first(tree, parents), signal.SIGKILL)
