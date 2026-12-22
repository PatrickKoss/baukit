"""Stops a shell script right after one of its forks, before the child has reset its traps.

dash drops a signal that reaches a child in that moment. The library stop_at_fork.c, preloaded into
the shell of the script, sends the stop signal there and holds the child back until
the SIGTERM of its parent has arrived too. So the loss does not depend on the load of the host.
"""

from __future__ import annotations

import contextlib
import os
import shutil
import signal
import subprocess
import sys
import time
import unittest
from collections.abc import Callable, Iterator
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

from process_runner import run_process

SOURCE = Path(__file__).with_name("stop_at_fork.c")
STOP_SECONDS = 30
IDLE_SECONDS = 3
SESSION_ENDS_SECONDS = 5
PARALLEL_RUNS = 8
RUNNING = "a running process"
needs_a_preloaded_library = unittest.skipUnless(
    sys.platform == "linux" and shutil.which("cc"), "LD_PRELOAD needs Linux and a C compiler"
)


@dataclass(frozen=True)
class ForkStop:
    """The number of the fork, and whether the child or the parent sends the signal.

    The group of the script gets SIGHUP, as from a closed terminal. With only_the_script its first
    process alone gets SIGTERM, as from a container runtime.
    """

    fork: int
    sender: str
    only_the_script: bool = False


@dataclass(frozen=True)
class Stopped:
    """How the script ended and what it left. The status is None when it hung."""

    status: int | None
    left: list[str]


def build_library(directory: Path) -> Path:
    library = directory / "stop_at_fork.so"
    flags = ["-shared", "-fPIC", "-Wall", "-Wextra", "-Werror"]
    run_process(["cc", *flags, "-o", str(library), str(SOURCE), "-ldl"], check=True)
    return library


def preloaded(library: Path, counter: Path, stop: ForkStop, command: list[str]) -> list[str]:
    settings = {
        "LD_PRELOAD": library,
        "FORK_COUNTER": counter,
        "STOP_AT_FORK": stop.fork,
        "FORK_STOPPED_BY": stop.sender,
        "FORK_SIGNALS": "script" if stop.only_the_script else "group",
    }
    return ["env", *(f"{name}={value}" for name, value in settings.items()), *command]


def running_in(session: int) -> list[int]:
    """The processes of a session, zombies left out."""
    running = []
    for stat in Path("/proc").glob("[0-9]*/stat"):
        with contextlib.suppress(FileNotFoundError, ProcessLookupError):
            state, _, _, of_the_process = stat.read_text().rpartition(")")[2].split()[:4]
            if state != "Z" and int(of_the_process) == session:
                running.append(int(stat.parent.name))
    return running


def outlasts_its_script(session: int) -> bool:
    """Whether a process of the session still runs once the stopped ones had time to end."""
    gives_up = time.monotonic() + SESSION_ENDS_SECONDS
    while running_in(session):
        if time.monotonic() > gives_up:
            return True
        time.sleep(0.05)
    return False


def end_session(process: subprocess.Popen) -> None:
    """Ends all processes of a script that got a session of its own."""
    for pid in running_in(process.pid):
        with contextlib.suppress(ProcessLookupError):
            os.kill(pid, signal.SIGKILL)
    process.wait()


def wait_for_the_end(
    process: subprocess.Popen, counter: Path, stop: ForkStop, left: Callable[[], list[str]]
) -> Stopped | None:
    """How the script ended, or None when it waits for its programs before it gets to the fork."""
    forks, changed = 0, time.monotonic()
    gives_up = changed + STOP_SECONDS
    try:
        while process.poll() is None and time.monotonic() < gives_up:
            time.sleep(0.05)
            now = counter.stat().st_size if counter.exists() else 0
            if now != forks:
                forks, changed = now, time.monotonic()
            if now < stop.fork and time.monotonic() - changed > IDLE_SECONDS:
                return None
        if process.returncode is None:
            return Stopped(None, [])
        if not counter.exists() or counter.stat().st_size < stop.fork:
            return None
        running = [RUNNING] if outlasts_its_script(process.pid) else []
        return Stopped(process.returncode, running + left())
    finally:
        end_session(process)


def stop_at_each_fork(
    run: Callable[[ForkStop], Stopped | None],
) -> Iterator[tuple[ForkStop, Stopped]]:
    """Runs the script once for each of its forks and sender."""
    with ThreadPoolExecutor(PARALLEL_RUNS) as pool:
        first, reached = 1, True
        while reached:
            stops = [
                ForkStop(fork, sender)
                for fork in range(first, first + PARALLEL_RUNS)
                for sender in ("child", "parent")
            ]
            for stop, stopped in zip(stops, pool.map(run, stops), strict=True):
                if stopped is None:
                    reached = False
                else:
                    yield stop, stopped
            first += PARALLEL_RUNS


def assert_stopped_at_each_fork(
    test: unittest.TestCase,
    run: Callable[[ForkStop], Stopped | None],
    own_status: int = 128 + signal.SIGHUP,
) -> None:
    """A stop ends the script with 129 and leaves nothing.

    Before the script set its traps, a stop ends it like any program and may leave an empty folder.
    When its cleanup already runs, it ends with own_status, its status without a stop.
    """
    ends = dict(stop_at_each_fork(run))
    stopped = Stopped(128 + signal.SIGHUP, [])
    test.assertIn(stopped, ends.values(), "no stop came after the traps")
    faults = [
        f"{stop}: {end}"
        for stop, end in ends.items()
        if end not in (stopped, Stopped(own_status, []))
        and (end.status != -signal.SIGHUP or RUNNING in end.left)
    ]
    test.assertEqual("\n".join(faults), "")
