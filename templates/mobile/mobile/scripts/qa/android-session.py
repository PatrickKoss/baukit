"""Wait until nobody uses the Android emulators of a start such as `make qa-android` anymore.

Usage: android-session.py SESSION_FILE PIDS_FILE IDLE_SECONDS

SESSION_FILE holds the pid of the session, which owns the device leases and the host lock.
PIDS_FILE holds the processes in charge of the emulators: the script that starts or stops them, and
in between the emulators themselves. Removes SESSION_FILE and exits 0 once the user is gone:

- the terminal of the start closed, or without a terminal, no QA command touched SESSION_FILE for
  IDLE_SECONDS
- every process in PIDS_FILE exited

Exits 1 once SESSION_FILE is gone or holds another pid, because a stop or a new start took over.
"""

import os
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

SUPERSEDED = 1
USAGE_ERROR = 2
ARGUMENTS = 3
POLL_SECONDS = 0.5


@dataclass(frozen=True)
class Session:
    file: Path
    pids: Path
    idle_seconds: float
    terminal_shell: int | None


def alive(pid: int) -> bool:
    command = ["ps", "-o", "stat=", "-p", str(pid)]
    listing = subprocess.run(  # noqa: S603 -- fixed ps command, no shell
        command, capture_output=True, text=True, check=False
    )
    state = listing.stdout.strip()
    return bool(state) and not state.startswith("Z")


def terminal_shell() -> int | None:
    """The shell whose exit closes the controlling terminal, if there is a terminal."""
    try:
        os.close(os.open("/dev/tty", os.O_RDWR | os.O_NOCTTY))
    except OSError:
        return None
    return os.getsid(0)


def user_gone(session: Session) -> bool:
    pids = [int(pid) for pid in session.pids.read_text(encoding="utf-8").split()]
    if pids and not any(alive(pid) for pid in pids):
        return True
    if session.terminal_shell is not None:
        return not alive(session.terminal_shell)
    return time.time() - session.file.stat().st_mtime > session.idle_seconds


def wait_for_end(session: Session) -> int:
    owner = session.file.read_text(encoding="utf-8")
    try:
        while session.file.read_text(encoding="utf-8") == owner:
            if user_gone(session):
                session.file.unlink()
                return 0
            time.sleep(POLL_SECONDS)
    except FileNotFoundError:
        return SUPERSEDED
    return SUPERSEDED


def main() -> int:
    arguments = sys.argv[1:]
    if len(arguments) != ARGUMENTS:
        print(__doc__, file=sys.stderr)
        return USAGE_ERROR
    file, pids, idle_seconds = arguments
    return wait_for_end(Session(Path(file), Path(pids), float(idle_seconds), terminal_shell()))


if __name__ == "__main__":
    sys.exit(main())
