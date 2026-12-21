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
import sys
import time
from pathlib import Path
from typing import TextIO

USAGE_ERROR = 2
ACQUIRE_ARGUMENTS = 4
RELEASE_ARGUMENTS = 2
POLL_SECONDS = 0.5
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


def alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def detach() -> None:
    os.setsid()
    os.chdir("/")
    null = os.open(os.devnull, os.O_RDWR)
    for descriptor in (0, 1, 2):
        os.dup2(null, descriptor)


def hold_in_background(lock: TextIO, owner_pid: int, state_dir: str) -> None:
    ready, started = os.pipe()
    if os.fork():
        os.close(started)
        os.read(ready, 1)
        return
    detach()
    write_holder(lock, {"pid": str(os.getpid()), "state_dir": state_dir})
    os.close(started)
    while alive(owner_pid):
        time.sleep(POLL_SECONDS)
    os._exit(0)


def acquire(path: Path, owner_pid: int, state_dir: str, wait_seconds: float) -> int:
    deadline = time.monotonic() + wait_seconds
    announced = False
    with open_lock(path) as lock:
        while not try_lock(lock):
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
        hold_in_background(lock, owner_pid, state_dir)
    return 0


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
                print(f"qa: process {holder['pid']} did not release {path}", file=sys.stderr)
                return 1
            with contextlib.suppress(ProcessLookupError):
                os.kill(int(holder["pid"]), signal.SIGTERM)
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
