"""Wait until nobody uses the Android emulators of a start such as `make qa-android` anymore.

Usage: android-session.py SESSION_FILE PIDS_FILE IDLE_SECONDS

SESSION_FILE holds the pid of the session, which owns the device leases and the host lock.
PIDS_FILE holds the processes in charge of the emulators: the script that starts or stops them, and
in between the emulators themselves. The word "command" before the script's pid says that it still
starts or stops them, which is no idle time. Removes SESSION_FILE and exits 0 once the user is gone:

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
COMMAND = "command"
POLL_SECONDS = 0.5


@dataclass(frozen=True)
class Session:
    file: Path
    pids: Path
    idle_seconds: float
    terminal_shell: int | None


def running_processes() -> set[int]:
    listing = subprocess.run(
        ["/bin/ps", "-axo", "pid=,stat="], capture_output=True, text=True, check=True
    )
    processes = (line.split() for line in listing.stdout.splitlines())
    return {int(pid) for pid, state, *_ in processes if not state.startswith("Z")}


def terminal_shell() -> int | None:
    """The shell whose exit closes the controlling terminal, if there is a terminal."""
    try:
        os.close(os.open("/dev/tty", os.O_RDWR | os.O_NOCTTY))
    except OSError:
        return None
    return os.getsid(0)


def user_gone(session: Session) -> bool:
    in_charge = session.pids.read_text(encoding="utf-8").split()
    pids = [int(pid) for pid in in_charge if pid != COMMAND]
    running = running_processes()
    if pids and running.isdisjoint(pids):
        return True
    if session.terminal_shell is not None:
        return session.terminal_shell not in running
    if COMMAND in in_charge:
        return False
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
