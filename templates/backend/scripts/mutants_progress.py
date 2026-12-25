"""What the mutation runs of a checkout keep in .mutants, so a killed run loses nothing.

progress.json holds the verdicts and the batch that runs. survivors.json lists every mutant whose
last test run caught nothing. Only one run at a time uses the folder, or the folder that the
checkouts of a product share for their builds. The kernel releases its lock when the run ends, and
no program the run started holds it.
"""

from __future__ import annotations

import contextlib
import fcntl
import json
import os
import signal
import subprocess
import time
from collections.abc import Iterator
from dataclasses import asdict, dataclass, field
from datetime import UTC, datetime
from pathlib import Path

from process_runner import run_process

PROGRESS = "progress.json"
SURVIVORS = "survivors.json"
RUN_LOCK = "run.lock"
RUNNING = "running.json"
# cargo-mutants holds a lock on this file in its output directory while it runs.
CARGO_MUTANTS_LOCK = Path("mutants.out", "lock.json")
ORPHAN_STOP_SECONDS = 60
ORPHAN_GRACE_SECONDS = 10
ZOMBIE = "Z"
PROC = Path("/proc")
PROC_SELF = PROC / "self" / "stat"
# starttime in proc_pid_stat(5), counted from the field after the state.
PROC_START_FIELD = 18
POLL_SECONDS = 0.1


class InUse(Exception):
    """Another mutation run uses the folder."""

    def __init__(self, folder: Path) -> None:
        super().__init__(f"another mutation run uses {folder}; wait until it ends")


def read_json(path: Path) -> dict:
    """The stored object, or nothing when the file is missing or was cut short."""
    try:
        stored = json.loads(path.read_text())
    except (FileNotFoundError, ValueError):
        return {}
    return stored if isinstance(stored, dict) else {}


def write_json(path: Path, value: object) -> None:
    """Write the file at once: a kill leaves the old content or the new one."""
    staged = path.with_name(f"{path.name}.tmp")
    staged.write_text(json.dumps(value, indent=2) + "\n")
    staged.replace(path)


def mutant_key(digest: str, name: str) -> str:
    """Names a mutant of one version of its file."""
    return f"{digest} {name}"


@dataclass
class Batch:
    """The mutants that cargo-mutants tests now: what the run read, and the digests of the files."""

    inputs: str
    files: dict[str, str]


@dataclass
class Progress:
    """The mutants that were tested, the oldest first, each with the inputs of its verdict.

    A verdict counts only for the inputs it was found with. None stands for a mutant whose test run
    proved nothing. Both put it behind the mutants without an entry.
    """

    verdicts: dict[str, str | None] = field(default_factory=dict)
    batch: Batch | None = None

    def counts(self, key: str, inputs: str) -> bool:
        return self.verdicts.get(key) == inputs

    def settle(self, key: str, inputs: str | None) -> None:
        self.verdicts.pop(key, None)
        self.verdicts[key] = inputs

    def start_round(self) -> None:
        """Make every mutant due again, in the order of its last test."""
        self.verdicts = dict.fromkeys(self.verdicts)


def load_progress(state: Path) -> Progress:
    stored = read_json(state / PROGRESS)
    if "verdicts" not in stored:
        return Progress()
    batch = stored["batch"]
    return Progress(stored["verdicts"], Batch(**batch) if batch else None)


def store_progress(state: Path, progress: Progress) -> None:
    write_json(state / PROGRESS, asdict(progress))


def mutation(name: str) -> str:
    """What a mutant changes, without its line and column."""
    return name.partition(": ")[2]


def load_survivors(state: Path) -> list[dict]:
    path = state / SURVIVORS
    return json.loads(path.read_text()) if path.is_file() else []


def update_survivors(state: Path, tested: dict[str, dict], digests: dict[str, str]) -> None:
    """Replace the entries of the `tested` mutants by name: only those with a "line" survived.

    An entry of another version of the file goes with the first result for the same change.
    """
    settled = {(mutant["file"], mutation(name)) for name, mutant in tested.items()}

    def replaced(entry: dict) -> bool:
        if entry["file_sha256"] == digests.get(entry["file"]):
            return entry["name"] in tested
        return (entry["file"], mutation(entry["name"])) in settled

    found_at = datetime.now(UTC).isoformat(timespec="seconds")
    kept = [entry for entry in load_survivors(state) if not replaced(entry)]
    kept += [
        {
            "file": mutant["file"],
            "line": mutant["line"],
            "name": name,
            "file_sha256": digests[mutant["file"]],
            "found_at": found_at,
        }
        for name, mutant in tested.items()
        if "line" in mutant
    ]
    kept.sort(key=lambda entry: (entry["file"], entry["line"], entry["name"]))
    write_json(state / SURVIVORS, kept)


def forget_removed_survivors(state: Path, listed: list[dict]) -> None:
    """Drop the survivors whose code is gone, given every mutant of the workspace."""
    present = {(mutant["file"], mutation(mutant["name"])) for mutant in listed}
    stored = load_survivors(state)
    kept = [entry for entry in stored if (entry["file"], mutation(entry["name"])) in present]
    if kept != stored:
        write_json(state / SURVIVORS, kept)


@contextlib.contextmanager
def only_run(folder: Path) -> Iterator[None]:
    """Keep other runs away from `folder`, and end what a killed run left running there."""
    folder.mkdir(parents=True, exist_ok=True)
    with (folder / RUN_LOCK).open("w") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise InUse(folder) from None
        stop_orphan(folder)
        yield


@contextlib.contextmanager
def recorded_process(
    folder: Path, process: subprocess.Popen, output: Path | None = None
) -> Iterator[None]:
    """Name the running program, so the next run can stop it when this one is killed.

    `output` is the output directory of a cargo-mutants. Any other program leads its own group.
    """
    running = {"pid": process.pid, "started": started_at(process.pid)}
    write_json(folder / RUNNING, running | ({"output": str(output)} if output else {}))
    try:
        yield
    finally:
        (folder / RUNNING).unlink(missing_ok=True)


def started_at(pid: int) -> str | None:
    """When the process started, which tells it from a later one with its number.

    `ps` derives the time from the wall clock, so a clock that jumps changes it. Linux also keeps
    the ticks since the boot.
    """
    if PROC_SELF.is_file():
        try:
            state, *fields = (PROC / str(pid) / "stat").read_text().rpartition(")")[2].split()
        except (FileNotFoundError, ProcessLookupError):
            return None
        started = fields[PROC_START_FIELD]
    else:
        command = ["ps", "-o", "stat=,lstart=", "-p", str(pid)]
        found = run_process(command, capture_output=True, text=True).stdout
        state, _, started = found.partition(" ")
    return None if state.startswith(ZOMBIE) else started.strip() or None


def runs_on(running: dict) -> bool:
    output, started = running.get("output"), running.get("started")
    if output and locked(Path(output) / CARGO_MUTANTS_LOCK):
        return True
    return started is not None and started_at(running["pid"]) == started


def stop_orphan(folder: Path) -> None:
    """Stop the program of a killed run, which still writes to the copy or to the build."""
    record = folder / RUNNING
    running = read_json(record)
    if running and runs_on(running):
        print(f"mutants: stopping process {running['pid']} that a killed run left behind")
        begun = time.monotonic()
        signal_orphan(running, 0)
        while runs_on(running):
            waited = time.monotonic() - begun
            if waited > ORPHAN_STOP_SECONDS:
                raise InUse(folder)
            signal_orphan(running, waited)
            time.sleep(POLL_SECONDS)
    record.unlink(missing_ok=True)


def signal_orphan(running: dict, waited: float) -> None:
    """Ask the program to end once, and kill a group that does not after the grace time."""
    with contextlib.suppress(ProcessLookupError):
        if "output" in running:
            if waited == 0:
                os.kill(running["pid"], signal.SIGINT)
        elif waited == 0:
            os.killpg(running["pid"], signal.SIGTERM)
        elif waited > ORPHAN_GRACE_SECONDS:
            os.killpg(running["pid"], signal.SIGKILL)


def locked(path: Path) -> bool:
    if not path.is_file():
        return False
    with path.open() as file:
        try:
            fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
    return False
