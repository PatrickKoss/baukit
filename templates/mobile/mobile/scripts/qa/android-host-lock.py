"""Hold the host lock that lets one project at a time run Android emulators.

Usage: android-host-lock.py acquire LOCK OWNER_PID STATE_DIR WAIT_SECONDS
       android-host-lock.py release LOCK STATE_DIR

Every project on a host shares one adb server, and Maestro always talks to the server on port
5037. While any emulator on it is offline, Maestro reports every device as not connected.

`acquire` leaves a background process that holds the lock until `release` stops it or OWNER_PID
exits. The kernel frees the lock when that process dies.
"""

import contextlib
import fcntl
import json
import os
import signal
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import TextIO

USAGE_ERROR = 2
ACQUIRE_ARGUMENTS = 4
RELEASE_ARGUMENTS = 2
POLL_SECONDS = 0.5
STANDARD_STREAMS = (0, 1, 2)
STAT_STATE = 0
STAT_START_TICKS = 19
ENDED_STATES = ("Z", "X")
RELEASE_TIMEOUT_SECONDS = 10


def open_lock(path: Path) -> TextIO:
    path.parent.mkdir(parents=True, exist_ok=True)
    return path.open("a+", encoding="utf-8")


def try_lock(lock: TextIO) -> bool:
    try:
        fcntl.flock(lock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        return False
    return True


def read_holder(path: Path) -> dict[str, str]:
    try:
        holder = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    return holder if isinstance(holder, dict) else {}


def write_holder(lock: TextIO, holder: dict[str, str]) -> None:
    lock.seek(0)
    lock.truncate()
    lock.write(json.dumps(holder))
    lock.flush()


def listed_process(pid: int) -> str:
    listing = subprocess.run(
        ["/bin/ps", "-axo", "pid=,stat=,lstart="], capture_output=True, text=True, check=False
    )
    for line in listing.stdout.splitlines():
        listed, _, process = line.strip().partition(" ")
        if listed == str(pid):
            return process.strip()
    return ""


def start_of(pid: int) -> str | None:
    """When the process started, or None once it ended. A reused pid has another start."""
    stat = Path(f"/proc/{pid}/stat")
    if Path("/proc/self/stat").exists():
        try:
            fields = stat.read_text(encoding="utf-8", errors="replace").rpartition(")")[2].split()
        except OSError:
            return None
        state, started = fields[STAT_STATE], fields[STAT_START_TICKS]
    else:
        state, _, started = listed_process(pid).partition(" ")
    return None if not state or state.startswith(ENDED_STATES) else started.strip()


@dataclass(frozen=True)
class Owner:
    pid: int
    started: str | None

    def alive(self) -> bool:
        return self.started is not None and start_of(self.pid) == self.started


def detach(*kept: int) -> None:
    os.setsid()
    os.chdir("/")
    null = os.open(os.devnull, os.O_RDWR)
    for descriptor in STANDARD_STREAMS:
        os.dup2(null, descriptor)
    for descriptor in map(int, os.listdir("/dev/fd")):
        if descriptor not in (*STANDARD_STREAMS, *kept):
            with contextlib.suppress(OSError):
                os.close(descriptor)


def hold_in_background(lock: TextIO, owner: Owner, state_dir: str) -> bool:
    """Returns whether the background process took over the lock."""
    ready, started = os.pipe()
    if os.fork():
        os.close(started)
        return bool(os.read(ready, 1))
    detach(lock.fileno(), started)
    pid = os.getpid()
    holder = {"pid": str(pid), "started": start_of(pid) or "", "state_dir": state_dir}
    write_holder(lock, holder)
    os.write(started, b"1")
    os.close(started)
    while owner.alive():
        time.sleep(POLL_SECONDS)
    os._exit(0)


def acquire(path: Path, owner_pid: int, state_dir: str, wait_seconds: float) -> int:
    deadline = time.monotonic() + wait_seconds
    announced = False
    owner = Owner(owner_pid, start_of(owner_pid))
    with open_lock(path) as lock:
        while not (owner.alive() and try_lock(lock)):
            if not owner.alive():
                print(f"qa: process {owner_pid} ended before it got {path}", file=sys.stderr)
                return 1
            holder = read_holder(path).get("state_dir", "another project")
            if time.monotonic() >= deadline:
                print(
                    f"qa: the Android emulators of {holder} still hold {path}"
                    f" after {wait_seconds:g} s; stop them or raise"
                    " BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS",
                    file=sys.stderr,
                )
                return 1
            if not announced:
                print(f"qa: waiting for the Android emulators of {holder}", file=sys.stderr)
                announced = True
            time.sleep(POLL_SECONDS)
        return 0 if hold_in_background(lock, owner, state_dir) else 1


def stop_holder(holder: dict[str, str]) -> None:
    pid = int(holder.get("pid", 0))
    if pid and start_of(pid) == holder.get("started"):
        with contextlib.suppress(ProcessLookupError):
            os.kill(pid, signal.SIGTERM)


def release(path: Path, state_dir: str) -> int:
    if not path.exists():
        return 0
    deadline = time.monotonic() + RELEASE_TIMEOUT_SECONDS
    with open_lock(path) as lock:
        while not try_lock(lock):
            holder = read_holder(path)
            if holder.get("state_dir") != state_dir:
                return 0
            if time.monotonic() >= deadline:
                print(f"qa: process {holder.get('pid')} did not release {path}", file=sys.stderr)
                return 1
            stop_holder(holder)
            time.sleep(POLL_SECONDS / 10)
    return 0


def main() -> int:
    arguments = sys.argv[2:]
    match sys.argv[1:2]:
        case ["acquire"] if len(arguments) == ACQUIRE_ARGUMENTS:
            lock, owner_pid, state_dir, wait_seconds = arguments
            return acquire(Path(lock), int(owner_pid), state_dir, float(wait_seconds))
        case ["release"] if len(arguments) == RELEASE_ARGUMENTS:
            return release(Path(arguments[0]), arguments[1])
    print(__doc__, file=sys.stderr)
    return USAGE_ERROR


if __name__ == "__main__":
    sys.exit(main())
