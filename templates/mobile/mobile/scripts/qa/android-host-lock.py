"""Hold the host lock that lets one project at a time run Android emulators.

Usage: android-host-lock.py acquire LOCK OWNER_PID STATE_DIR WAIT_SECONDS [STOP_DIRECTORY]
       android-host-lock.py release LOCK STATE_DIR
       android-host-lock.py started PID
       android-host-lock.py lock DESCRIPTOR PATH WAIT_SECONDS
       android-host-lock.py emulators DIRECTORY

Every project on a host shares one adb server, and Maestro always talks to the server on port
5037. While any emulator on it is offline, Maestro reports every device as not connected.

`acquire` leaves a background process that holds the lock until `release` stops it. When OWNER_PID
exits first, that process runs `android-env.sh stop` in STOP_DIRECTORY and frees the lock only after
that succeeded. When repeated runs fail, it keeps the lock until `release` or until the lock file
is gone, and the lock file names the command to run. An unexpected failure of its own goes to
android-host-lock.log and it looks again. Once STATE_DIR or STOP_DIRECTORY was deleted,
no script can stop the emulators, so on Linux that process kills those that run in STATE_DIR.

`started` prints when a process started and fails once it ended. A pid file keeps that next to the
pid, because another process may have the pid later.

`lock` takes the lock of a file that the caller has open, and names the holder when it cannot.

`emulators` prints the pid and the AVD of every emulator that runs in the directory, on Linux.
"""

import contextlib
import fcntl
import json
import os
import shlex
import signal
import subprocess
import sys
import time
import traceback
from dataclasses import dataclass
from pathlib import Path
from typing import TextIO

USAGE_ERROR = 2
ACQUIRE_ARGUMENTS = (4, 5)
RELEASE_ARGUMENTS = 2
LOCK_ARGUMENTS = 3
LOCK_POLL_SECONDS = 0.05
ANNOUNCE_SECONDS = 1.0
POLL_SECONDS = 0.5
STANDARD_STREAMS = (0, 1, 2)
STAT_STATE = 0
STAT_START_TICKS = 19
ENDED_STATES = ("Z", "X")
RELEASE_TIMEOUT_SECONDS = 10
STOP_ATTEMPTS = 3
STOP_TIMEOUT_SECONDS = 300
TERM_SECONDS = 30
KILL_SECONDS = 10
MAX_LOGGED_FAILURES = 20
PROC = Path("/proc")
PROC_SELF_FD = PROC / "self/fd"
DELETED = " (deleted)"
STOP_LOG = "android-host-lock.log"
MANUAL_STOP = "make qa-android-down"
AVD_OPTION = b"-avd"
COMMAND_LENGTH = 80


def open_lock(path: Path) -> TextIO:
    path.parent.mkdir(parents=True, exist_ok=True)
    return path.open("a+", encoding="utf-8")


def try_lock(descriptor: int) -> bool:
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        return False
    return True


def holds_flock(descriptor: Path, status: os.stat_result) -> bool:
    try:
        if not os.path.samestat(descriptor.stat(), status):
            return False
        table = descriptor.parent.with_name("fdinfo") / descriptor.name
        return " FLOCK " in " ".join(table.read_text(encoding="utf-8").split())
    except OSError:
        return False


def flock_holders(path: Path) -> str:
    """The processes that hold a flock on the file. The system's table of locks names the process
    that took the lock, which may have ended since."""
    status = path.stat()
    pids = {
        descriptor.parts[-3]
        for descriptor in PROC.glob("[0-9]*/fd/*")
        if holds_flock(descriptor, status)
    }
    return ", ".join(f"pid {pid} ({command_of(pid)})" for pid in sorted(pids)) or "another process"


def command_of(pid: str) -> str:
    return b" ".join(arguments_of(PROC / pid)).decode(errors="replace")[:COMMAND_LENGTH]


def arguments_of(process: Path) -> list[bytes]:
    try:
        return (process / "cmdline").read_bytes().split(b"\0")[:-1]
    except OSError:
        return []


def take_lock(descriptor: int, path: Path, wait_seconds: float) -> int:
    started = time.monotonic()
    announced = False
    while not try_lock(descriptor):
        waited = time.monotonic() - started
        if waited >= wait_seconds:
            holders = flock_holders(path)
            print(
                f"qa: {path} is still locked after {wait_seconds:g} s, by {holders}",
                file=sys.stderr,
            )
            return 1
        if waited >= ANNOUNCE_SECONDS and not announced:
            print(f"qa: waiting for {path}, locked by {flock_holders(path)}", file=sys.stderr)
            announced = True
        time.sleep(LOCK_POLL_SECONDS)
    return 0


def read_lock_file(path: Path) -> dict[str, str]:
    try:
        holder = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    return holder if isinstance(holder, dict) else {}


def read_holder(path: Path) -> dict[str, str]:
    """What the lock file says about its holder, or nothing when that process ended."""
    holder = read_lock_file(path)
    return holder if holder_pid(holder) else {}


def holder_pid(holder: dict[str, str]) -> int | None:
    """A gate that holds the lock names its process `keeper`, so that no `release` signals it."""
    pid = str(holder.get("keeper") or holder.get("pid") or "")
    running = pid.isdigit() and start_of(int(pid)) == holder.get("started")
    return int(pid) if running else None


def describe(holder: dict[str, str]) -> str:
    if not holder:
        return "another project"
    command = holder.get("command", MANUAL_STOP)
    place = " there" if command == MANUAL_STOP else ""
    return (
        f"{holder.get('state_dir')} (pid {holder_pid(holder)}, stop them with '{command}'{place})"
    )


def guards_its_path(lock: TextIO) -> bool:
    """Whether others can still wait for this lock. Nobody can once its file was deleted."""
    try:
        return os.path.samestat(os.stat(lock.name), os.fstat(lock.fileno()))
    except FileNotFoundError:
        return False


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


def kill_group(leader: int) -> None:
    """Kill the group of a child and reap the child.

    A signal handler that raises inside `Popen.wait` can leave the lock of the process taken, and
    then another `Popen.wait` blocks forever.
    """
    with contextlib.suppress(ProcessLookupError, ChildProcessError):
        os.killpg(leader, signal.SIGKILL)
        os.waitpid(leader, 0)


def stop_once(directory: str, state_dir: str) -> bool:
    environment = {
        **os.environ,
        "BAUKIT_GATE_ANDROID_HOST_LOCK": "held",
        "BAUKIT_QA_STATE_DIR": state_dir,
    }
    try:
        Path(state_dir).mkdir(parents=True, exist_ok=True)
        with Path(state_dir, STOP_LOG).open("a", encoding="utf-8") as log:
            process = subprocess.Popen(
                ["/usr/bin/env", "bash", "android-env.sh", "stop"],
                cwd=directory,
                env=environment,
                stdout=log,
                stderr=log,
                start_new_session=True,
            )
    except OSError:
        return False
    try:
        return process.wait(STOP_TIMEOUT_SECONDS) == 0
    except subprocess.TimeoutExpired:
        return False
    finally:
        if process.poll() is None:
            kill_group(process.pid)


def stop_emulators(directory: str, state_dir: str) -> bool:
    for _ in range(STOP_ATTEMPTS):
        if stop_once(directory, state_dir):
            return True
        time.sleep(POLL_SECONDS)
    return False


@dataclass(frozen=True)
class Emulator:
    pid: int
    avd: str
    place: str


def emulators_in(directory: str) -> list[Emulator]:
    """The processes that run an AVD from inside the directory."""
    found = []
    for process in PROC.glob("[0-9]*"):
        with contextlib.suppress(OSError):
            place = os.readlink(process / "cwd")
            arguments = arguments_of(process)
            if place.startswith(f"{directory}/") and AVD_OPTION in arguments[:-1]:
                avd = arguments[arguments.index(AVD_OPTION) + 1]
                found.append(Emulator(int(process.name), avd.decode(errors="replace"), place))
    return found


class StateDirectory:
    """The project's state directory, held open so that a deletion differs from a move."""

    def __init__(self, path: str):
        Path(path).mkdir(parents=True, exist_ok=True)
        self.descriptor = os.open(path, os.O_RDONLY | os.O_DIRECTORY)

    def deleted(self) -> bool:
        return PROC_SELF_FD.is_dir() and os.stat(self.descriptor).st_nlink == 0

    def emulators(self) -> list[int]:
        """The processes that run an AVD in this directory, also after a move, or that ran in it
        when it was deleted."""
        if not PROC_SELF_FD.is_dir():
            return []
        inside = os.readlink(PROC_SELF_FD / str(self.descriptor)).removesuffix(DELETED)
        return [
            emulator.pid
            for emulator in emulators_in(inside)
            if not self.deleted() or emulator.place.endswith(DELETED)
        ]

    def kill_emulators(self) -> bool:
        if not PROC_SELF_FD.is_dir():
            return False
        for signum, seconds in ((signal.SIGTERM, TERM_SECONDS), (signal.SIGKILL, KILL_SECONDS)):
            for pid in self.emulators():
                with contextlib.suppress(ProcessLookupError):
                    os.kill(pid, signum)
            deadline = time.monotonic() + seconds
            while self.emulators() and time.monotonic() < deadline:
                time.sleep(POLL_SECONDS)
        return not self.emulators()


@dataclass(frozen=True)
class Project:
    state: StateDirectory
    state_dir: str
    stop_directory: str

    def deleted(self) -> bool:
        """Whether the scripts or what they know of the emulators are gone."""
        return self.state.deleted() or not Path(self.stop_directory).is_dir()

    def stop(self) -> bool:
        return not self.deleted() and stop_emulators(self.stop_directory, self.state_dir)

    def manual_stop(self, lock: str) -> str:
        if self.deleted():
            pids = " ".join(map(str, self.state.emulators()))
            return (
                f"kill -KILL {pids}" if pids else f"end its emulators, then rm {shlex.quote(lock)}"
            )
        if Path(self.state_dir) in Path(self.stop_directory).parents:
            return shlex.join(["bash", f"{self.stop_directory}/android-env.sh"])
        return MANUAL_STOP


def append_failure(state_dir: str, lock: str, failure: str) -> None:
    """Writes to the log of the project, or beside the lock once the project is gone."""
    for log in (Path(state_dir, STOP_LOG), Path(f"{lock}.log")):
        with contextlib.suppress(OSError), log.open("a", encoding="utf-8") as output:
            output.write(failure)
            return


def hold(lock: TextIO, holder: dict[str, str], owner: Owner, project: Project | None) -> None:
    """Returns once the emulators of the project ended and the lock may go."""
    while owner.alive() and not (project and project.state.deleted()):
        time.sleep(POLL_SECONDS)
    if not project or project.stop():
        return
    named = ""
    while not (project.deleted() and project.state.kill_emulators()) and guards_its_path(lock):
        command = project.manual_stop(lock.name)
        if command != named:
            write_holder(lock, {**holder, "command": command})
            named = command
        time.sleep(POLL_SECONDS)


def hold_despite_failures(
    lock: TextIO, holder: dict[str, str], owner: Owner, project: Project | None
) -> None:
    """An unexpected failure says nothing about the emulators, so it never frees the lock."""
    logged: set[str] = set()
    while True:
        try:
            if not logged or guards_its_path(lock):
                hold(lock, holder, owner, project)
            return
        except Exception:
            failure = traceback.format_exc()
            if failure not in logged and len(logged) < MAX_LOGGED_FAILURES:
                append_failure(holder["state_dir"], lock.name, failure)
                logged.add(failure)
            time.sleep(POLL_SECONDS)


def hold_in_background(lock: TextIO, owner: Owner, state_dir: str, stop_directory: str) -> bool:
    """Returns whether the background process took over the lock."""
    state = StateDirectory(state_dir) if stop_directory else None
    project = Project(state, state_dir, stop_directory) if state else None
    ready, started = os.pipe()
    if os.fork():
        os.close(started)
        return bool(os.read(ready, 1))
    detach(lock.fileno(), started, *([state.descriptor] if state else []))
    pid = os.getpid()
    holder = {"pid": str(pid), "started": start_of(pid) or "", "state_dir": state_dir}
    write_holder(lock, holder)
    os.write(started, b"1")
    os.close(started)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    try:
        hold_despite_failures(lock, holder, owner, project)
    finally:
        os._exit(0)


def acquire(
    path: Path, owner_pid: int, state_dir: str, wait_seconds: float, stop_directory: str = ""
) -> int:
    deadline = time.monotonic() + wait_seconds
    announced = False
    owner = Owner(owner_pid, start_of(owner_pid))
    with open_lock(path) as lock:
        while not (owner.alive() and try_lock(lock.fileno())):
            if not owner.alive():
                print(f"qa: process {owner_pid} ended before it got {path}", file=sys.stderr)
                return 1
            holder = describe(read_holder(path))
            if time.monotonic() >= deadline:
                print(
                    f"qa: the Android emulators of {holder} still hold {path}"
                    f" after {wait_seconds:g} s; wait longer with"
                    " BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS",
                    file=sys.stderr,
                )
                return 1
            if not announced:
                print(f"qa: waiting for the Android emulators of {holder}", file=sys.stderr)
                announced = True
            time.sleep(POLL_SECONDS)
        return 0 if hold_in_background(lock, owner, state_dir, stop_directory) else 1


def stop_holder(holder: dict[str, str]) -> None:
    pid = holder_pid(holder)
    if pid:
        with contextlib.suppress(ProcessLookupError):
            os.kill(pid, signal.SIGTERM)


def release(path: Path, state_dir: str) -> int:
    if not path.exists():
        return 0
    deadline = time.monotonic() + RELEASE_TIMEOUT_SECONDS
    with open_lock(path) as lock:
        while not try_lock(lock.fileno()):
            if read_lock_file(path).get("state_dir", state_dir) != state_dir:
                return 0
            if time.monotonic() >= deadline:
                print(f"qa: {path} is still held by {describe(read_holder(path))}", file=sys.stderr)
                return 1
            stop_holder(read_holder(path))
            time.sleep(POLL_SECONDS / 10)
    return 0


def print_start(pid: str) -> int:
    started = start_of(int(pid)) if pid.isdigit() else None
    if started is None:
        return 1
    print(started)
    return 0


def main() -> int:
    arguments = sys.argv[2:]
    match sys.argv[1:2]:
        case ["acquire"] if len(arguments) in ACQUIRE_ARGUMENTS:
            lock, owner_pid, state_dir, wait_seconds, *stop_directory = arguments
            wait = float(wait_seconds)
            return acquire(Path(lock), int(owner_pid), state_dir, wait, *stop_directory)
        case ["release"] if len(arguments) == RELEASE_ARGUMENTS:
            return release(Path(arguments[0]), arguments[1])
        case ["lock"] if len(arguments) == LOCK_ARGUMENTS:
            return take_lock(int(arguments[0]), Path(arguments[1]), float(arguments[2]))
        case ["emulators"] if len(arguments) == 1:
            for emulator in emulators_in(os.path.realpath(arguments[0])):
                print(emulator.pid, emulator.avd)
            return 0
        case ["started"] if len(arguments) == 1:
            return print_start(arguments[0])
    print(__doc__, file=sys.stderr)
    return USAGE_ERROR


if __name__ == "__main__":
    sys.exit(main())
