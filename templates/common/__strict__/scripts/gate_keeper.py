"""Keep the emulator host lock until the emulators of a gate are proven to be gone.

Usage: gate_keeper.py LOCK_FD SLOT_FDS PROJECT LOG STOP_COMMAND...

A gate takes the lock and hands it to this process, which has its own session and so outlives every
signal to the gate. The gate and its emulator steps write to the standard input: `start PID` for a
step that leads its own process group, `end PID` once that step exited by itself, and `done`. On
`done`, or on the end of the input because the gate died, the keeper ends the groups that still
run, runs the stop command and looks for an emulator or a pool lease of this session. A warm pool
emulator without a lease of this session stays up for the next one.

Only then it frees the lock. When repeated stops do not help, it ends the session's own emulators
itself. When even that fails, it keeps the lock, names the project and the command to run in the
lock file, and frees the lock once somebody stopped the emulators.

A step that runs its emulator in a container labels it `baukit.emulator-session=SESSION` and, before
that, creates the file `emulator-containers/SESSION` in baukit's cache directory. Such a container
survives its docker client, and nothing in /proc ties it to the step.
"""

from __future__ import annotations

import contextlib
import json
import os
import re
import select
import shlex
import shutil
import signal
import subprocess
import sys
import time
import uuid
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import BinaryIO

from gate_processes import (
    POLL_SECONDS,
    PROC,
    LockBusyError,
    Process,
    command_of,
    end_process_trees,
    flock_within,
    never,
)
from process_runner import run_process, start_process

SESSION_ENV = "BAUKIT_GATE_EMULATOR_SESSION"
DEVICE_OWNER_ENV = "BAUKIT_QA_DEVICE_OWNER_PID"
POOL_DIR_ENV = "BAUKIT_QA_ANDROID_POOL_DIR"
EMULATOR_HOST_ENV = "BAUKIT_GATE_ANDROID_HOST_LOCK"
GRACE_ENV = "BAUKIT_GATE_INTERRUPT_GRACE_SECONDS"
GRACE_SECONDS = 30.0
STOP_ATTEMPTS = 3
STOP_PAUSE_SECONDS = 1
STOP_TIMEOUT_SECONDS = 300
KILL_SECONDS = 10
POOL_LOCK_SECONDS = 30
DOCKER_TIMEOUT_SECONDS = 60
CONTAINER_LABEL = "baukit.emulator-session"
MANUAL_STOP = "make qa-android-down"
POOL_AVD = "baukit-pool-"
AVD_ARGUMENT = re.compile(r"(?:^|\s)-avd\s+(\S+)")
STOPPED = "stopped"
# Runs before the step in the step's own process, so no gate that dies can leave it unreported.
REGISTER = 'echo "start $$" >&0; exec "$@" </dev/null'


@dataclass(frozen=True)
class Teardown:
    """How the emulators of a gate stop: the command, if the project has one, and its log."""

    project: Path
    log: Path
    command: tuple[str, ...]


class Keeper:
    """The gate's side of the process that holds the emulator host lock."""

    def __init__(self, held: tuple[int, ...], teardown: Teardown, environment: Mapping[str, str]):
        """Hand over the lock, the first of the held files. The caller keeps the others, its slots,
        which the keeper holds as well."""
        lock, *slots = held
        self.session = uuid.uuid4().hex
        with teardown.log.open("a") as output:
            self.process = start_process(
                [
                    sys.executable,
                    str(Path(__file__).resolve()),
                    str(lock),
                    ",".join(map(str, slots)),
                    str(teardown.project),
                    str(teardown.log.resolve()),
                    *teardown.command,
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=output,
                env={**environment, SESSION_ENV: self.session},
                pass_fds=held,
                start_new_session=True,
                cwd=teardown.project,
            )
        os.close(lock)
        self.answer = b""

    def step_environment(self) -> dict[str, str]:
        return {DEVICE_OWNER_ENV: str(self.process.pid), SESSION_ENV: self.session}

    def step_command(self, command: list[str]) -> list[str]:
        """The command for a step whose standard input is `inbox`."""
        return ["/bin/sh", "-c", REGISTER, "sh", *command]

    @property
    def inbox(self) -> BinaryIO:
        return self.process.stdin

    def step_ended(self, pid: int) -> None:
        self.tell(f"end {pid}")

    def tell(self, message: str) -> None:
        with contextlib.suppress(BrokenPipeError):
            os.write(self.inbox.fileno(), f"{message}\n".encode())

    def finish(self, cut_short: Callable[[], bool] = never) -> str:
        """Wait until the lock is free or cannot become free; return what went wrong, if anything.
        A call after an interrupted one goes on waiting."""
        self.tell("done")
        output = self.process.stdout.fileno()
        while not cut_short():
            if not select.select([output], [], [], POLL_SECONDS)[0]:
                continue
            if not (part := os.read(output, 4096)):
                break
            self.answer += part
        else:
            return f"process {self.process.pid} still stops the emulators"
        answer = self.answer.decode() or "the process that held the emulator host lock died"
        return "" if answer == STOPPED else answer


@dataclass(frozen=True)
class Emulator:
    process: Process
    avd: str


@dataclass(frozen=True)
class PoolLease:
    path: Path
    slot: str
    avd: str


def processes_with(text: str) -> dict[int, str]:
    """The command lines of the running processes that have the text in their environment."""
    if not (PROC / "self/environ").exists():
        listing = run_process(
            ["ps", "-Eww", "-axo", "pid=,command="], capture_output=True, text=True
        ).stdout
        entries = (line.strip().partition(" ") for line in listing.splitlines() if text in line)
        return {int(pid): command for pid, _, command in entries}
    found = {}
    for entry in PROC.iterdir():
        if entry.name.isdigit():
            with contextlib.suppress(OSError):
                if text.encode() in (entry / "environ").read_bytes():
                    found[int(entry.name)] = command_of(int(entry.name))
    return found


def avd_of(command: str) -> str:
    match = AVD_ARGUMENT.search(command)
    return match.group(1) if match else ""


def docker(*arguments: str) -> str | None:
    """The output of a docker command, or None when it failed."""
    if not shutil.which("docker"):
        return None
    try:
        result = run_process(
            ["docker", *arguments], capture_output=True, text=True, timeout=DOCKER_TIMEOUT_SECONDS
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    return result.stdout if result.returncode == 0 else None


class Containers:
    """The containers that run emulators of one session. Without the session's file there are none,
    so a gate that never used docker does not depend on it."""

    def __init__(self, token: str, directory: Path):
        self.filter = f"label={CONTAINER_LABEL}={token}"
        self.file = directory / token

    def ids(self) -> list[str] | None:
        """The containers, or None while docker does not answer."""
        if not self.file.exists():
            return []
        listing = docker("ps", "--all", "--quiet", "--filter", self.filter)
        return None if listing is None else listing.split()

    def left(self) -> list[str]:
        ids = self.ids()
        if ids is None:
            return [f"perhaps containers with {self.filter}, docker does not answer"]
        return [f"emulator container {container}" for container in ids]

    def end(self) -> None:
        if ids := self.ids():
            docker("stop", "-t", str(KILL_SECONDS), *ids)
        if ids := self.ids():
            docker("rm", "--force", *ids)

    def manual_stop(self) -> list[str]:
        ids = self.ids()
        if ids is None:
            return [f"docker ps --all --filter {self.filter}"]
        return [f"docker rm --force {' '.join(ids)}"] if ids else []


class Session:
    """The emulators, containers and pool leases of one gate, recognised by the session's variable
    in their environment, by their label and by the keeper as the lease's owner."""

    def __init__(self, token: str, owner: int, pool: Path, containers: Path):
        self.token = token
        self.owner = owner
        self.pool = pool
        self.containers = Containers(token, containers)

    @classmethod
    def from_environment(cls, environment: Mapping[str, str]) -> Session:
        cache = Path(environment.get("XDG_CACHE_HOME") or Path.home() / ".cache", "baukit")
        pool = Path(environment.get(POOL_DIR_ENV) or cache / "android-pool")
        return cls(environment[SESSION_ENV], os.getpid(), pool, cache / "emulator-containers")

    def leases(self) -> list[PoolLease]:
        leases = []
        for path in sorted(self.pool.glob("slot-*.lease")):
            with contextlib.suppress(OSError):
                lines = path.read_text(encoding="utf-8").splitlines()
                fields = dict(line.partition("=")[::2] for line in lines)
                if fields.get("owner_pid") == str(self.owner):
                    slot = path.stem.removeprefix("slot-")
                    leases.append(PoolLease(path, slot, fields.get("avd", "")))
        return leases

    def emulators(self) -> list[Emulator]:
        """Everything this session has to stop: its emulators, but no idle one of the pool."""
        leases = self.leases()
        leased = {lease.avd for lease in leases}
        started = [
            Emulator(Process.of(pid), avd)
            for pid, command in processes_with(f"{SESSION_ENV}={self.token}").items()
            if (avd := avd_of(command)) and (not avd.startswith(POOL_AVD) or avd in leased)
        ]
        return started + [
            emulator for lease in leases if (emulator := self.reused(lease)) not in (None, *started)
        ]

    def reused(self, lease: PoolLease) -> Emulator | None:
        """The leased emulator when an earlier session started it."""
        try:
            pid = int((self.pool / f"slot-{lease.slot}.pid").read_text().split()[0])
        except (OSError, ValueError, IndexError):
            return None
        process = Process.of(pid)
        if not lease.avd or avd_of(command_of(pid)) != lease.avd or not process.alive():
            return None
        return Emulator(process, lease.avd)

    def left(self) -> list[str]:
        return [
            *(f"emulator {item.avd} (pid {item.process.pid})" for item in self.emulators()),
            *self.containers.left(),
            *(f"lease {lease.path}" for lease in self.leases()),
        ]

    def manual_stop(self) -> str:
        """What ends the rest without the project's scripts."""
        pids = " ".join(str(item.process.pid) for item in self.emulators())
        leases = shlex.join(str(lease.path) for lease in self.leases())
        return "; ".join(
            [
                *([f"kill -KILL {pids}"] if pids else []),
                *self.containers.manual_stop(),
                *([f"rm {leases}"] if leases else []),
            ]
        )

    def end(self) -> str:
        """Kill what is left without the project's scripts; return what stood in the way."""
        self.containers.end()
        emulators = [item.process for item in self.emulators()]
        for signum in (signal.SIGTERM, signal.SIGKILL):
            for process in emulators:
                process.signal(signum)
            deadline = time.monotonic() + KILL_SECONDS
            while any(process.alive() for process in emulators) and time.monotonic() < deadline:
                time.sleep(POLL_SECONDS)
        return "" if any(process.alive() for process in emulators) else self.drop_leases()

    def drop_leases(self) -> str:
        path = self.pool / "pool.lock"
        if not self.leases():
            return ""
        try:
            with path.open("a+") as lock:
                flock_within(lock.fileno(), path, POOL_LOCK_SECONDS)
                for lease in self.leases():
                    lease.path.unlink()
        except (OSError, LockBusyError) as error:
            return str(error)
        return ""


def listen(inbox: BinaryIO) -> list[Process]:
    """Follow the gate until it is done or gone; return the steps that did not exit on their own."""
    steps: dict[int, Process] = {}
    for line in inbox:
        match line.split():
            case [b"start", pid]:
                steps[int(pid)] = Process.of(int(pid))
            case [b"end", pid]:
                steps.pop(int(pid), None)
            case [b"done"]:
                break
    return list(steps.values())


def end_steps(steps: list[Process], grace: float) -> None:
    """End the groups of the steps, except one whose number belongs to a new process by now."""
    ours = [step.pid for step in steps if step.alive() or Process.of(step.pid).started is None]
    if ours:
        end_process_trees(ours, grace)


def run_stop(command: list[str], environment: dict[str, str], log: Path) -> bool:
    try:
        with log.open("a") as output:
            print(f"\n==> {' '.join(command)}", file=output, flush=True)
            process = start_process(
                command,
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=subprocess.STDOUT,
                env=environment,
                start_new_session=True,
            )
    except OSError as error:
        print(f"gate: cannot run {' '.join(command)}: {error}", file=sys.stderr, flush=True)
        return False
    try:
        return process.wait(STOP_TIMEOUT_SECONDS) == 0
    except subprocess.TimeoutExpired:
        end_process_trees([process.pid], KILL_SECONDS)
        process.wait()
        return False


def stop_emulators(session: Session, command: list[str], log: Path) -> tuple[bool, str]:
    """Stop them until nothing is left; return whether nothing is, and what went wrong."""
    environment = {**os.environ, DEVICE_OWNER_ENV: str(session.owner), EMULATOR_HOST_ENV: "held"}
    for attempt in range(STOP_ATTEMPTS):
        if attempt:
            time.sleep(STOP_PAUSE_SECONDS)
        stops = not command or run_stop(command, environment, log)
        if stops and not session.left():
            return True, ""
    left = session.left()
    obstacle = session.end()
    remaining = session.left()
    problem = "the emulators did not stop" if left else "the stop command of the emulators failed"
    if remaining:
        return False, "; ".join(
            [problem, *([obstacle] if obstacle else []), f"left: {', '.join(remaining)}"]
        )
    return True, f"{problem}, so the gate killed them: {', '.join(left)}" if left else problem


def write_holder(lock: int, holder: dict[str, str]) -> None:
    os.ftruncate(lock, 0)
    os.pwrite(lock, json.dumps(holder).encode(), 0)


def grace_seconds(environment: Mapping[str, str]) -> float:
    try:
        return max(0.0, float(environment[GRACE_ENV]))
    except (KeyError, ValueError):
        return GRACE_SECONDS


def reply(text: str) -> None:
    """Answer the gate, which waits for the end of the output. It may be gone."""
    with contextlib.suppress(BrokenPipeError):
        os.write(sys.stdout.fileno(), text.encode())
    os.dup2(sys.stderr.fileno(), sys.stdout.fileno())


def main(argv: list[str]) -> int:
    for signum in (signal.SIGINT, signal.SIGTERM):
        signal.signal(signum, lambda _signum, _frame: None)
    lock, slots = int(argv[0]), [int(slot) for slot in argv[1].split(",") if slot]
    project, log, stop = argv[2], Path(argv[3]), argv[4:]
    session = Session.from_environment(os.environ)
    holder = {
        "state_dir": project,
        "keeper": str(session.owner),
        "started": Process.of(session.owner).started or "",
    }
    write_holder(lock, holder)
    end_steps(listen(sys.stdin.buffer), grace_seconds(os.environ))
    free, problem = stop_emulators(session, stop, log)
    for slot in slots:
        os.close(slot)
    if not free:
        scripted = stop and Path(project).is_dir()
        way_out = MANUAL_STOP if scripted else session.manual_stop()
        write_holder(lock, {**holder, "command": way_out})
        reply(
            f"{problem}. Process {session.owner} keeps the emulator host lock until they are gone; "
            f"run '{way_out}'{f' in {project}' if scripted else ''}"
        )
        while session.left():
            time.sleep(POLL_SECONDS)
            if not session.emulators():
                session.drop_leases()
    session.containers.file.unlink(missing_ok=True)
    os.close(lock)
    reply(problem or STOPPED)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
