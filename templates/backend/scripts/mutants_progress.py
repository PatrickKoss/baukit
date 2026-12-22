"""What the mutation runs of a checkout keep in .mutants, so a killed run loses nothing.

progress.json holds the verdicts and the batch that runs. survivors.json lists every mutant whose
last test run caught nothing. Only one run at a time uses the folder.
"""

from __future__ import annotations

import contextlib
import fcntl
import json
import os
import signal
import time
from collections.abc import Iterator
from dataclasses import asdict, dataclass, field
from datetime import UTC, datetime
from pathlib import Path

PROGRESS = "progress.json"
SURVIVORS = "survivors.json"
RUN_LOCK = "run.lock"
RUNNING = "running.json"
# cargo-mutants holds a lock on this file in its output directory while it runs.
CARGO_MUTANTS_LOCK = Path("mutants.out", "lock.json")
ORPHAN_STOP_SECONDS = 60
POLL_SECONDS = 0.1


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
    empty_runs: int = 0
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
    path = state / PROGRESS
    stored = json.loads(path.read_text()) if path.is_file() else {}
    if "verdicts" not in stored:
        return Progress()
    batch = stored["batch"]
    return Progress(stored["verdicts"], stored["empty_runs"], Batch(**batch) if batch else None)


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
def only_run(state: Path) -> Iterator[None]:
    """Keep other runs away from `state`, and end what a killed run left running there."""
    state.mkdir(parents=True, exist_ok=True)
    with (state / RUN_LOCK).open("w") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise SystemExit(
                f"mutants: another mutation run uses {state}; wait until it ends"
            ) from None
        stop_orphan(state)
        yield


@contextlib.contextmanager
def recorded_process(state: Path, pid: int, output: Path) -> Iterator[None]:
    """Name the running cargo-mutants, so the next run can stop it when this one is killed."""
    write_json(state / RUNNING, {"pid": pid, "output": str(output)})
    try:
        yield
    finally:
        (state / RUNNING).unlink(missing_ok=True)


def stop_orphan(state: Path) -> None:
    """Stop the cargo-mutants of a killed run, which still mutates the copy of the repository."""
    record = state / RUNNING
    if not record.is_file():
        return
    running = json.loads(record.read_text())
    lock = Path(running["output"]) / CARGO_MUTANTS_LOCK
    if locked(lock):
        print("mutants: stopping the cargo-mutants that a killed run left behind")
        with contextlib.suppress(ProcessLookupError):
            os.kill(running["pid"], signal.SIGINT)
        gives_up = time.monotonic() + ORPHAN_STOP_SECONDS
        while locked(lock):
            if time.monotonic() > gives_up:
                raise SystemExit(f"mutants: process {running['pid']} of a killed run does not end")
            time.sleep(POLL_SECONDS)
    record.unlink()


def locked(path: Path) -> bool:
    if not path.is_file():
        return False
    with path.open() as file:
        try:
            fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
    return False
