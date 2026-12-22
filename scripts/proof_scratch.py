"""A scratch copy of the repository to apply a mutant in, and the verdict of a proof run there."""

from __future__ import annotations

import os
import signal
import subprocess
import time
from dataclasses import dataclass
from enum import Enum
from pathlib import Path

from process_runner import run_process, start_process
from proof_headers import Mutant

ERROR_LINES = 15


class Verdict(Enum):
    HOLDS = "holds"
    FAILS = "fails"
    ERROR = "error"


@dataclass(frozen=True)
class Outcome:
    verdict: Verdict
    detail: str = ""


@dataclass(frozen=True)
class Output:
    status: int | None
    stdout: str
    stderr: str

    def error(self, reason: str) -> Outcome:
        if self.status is None:
            return Outcome(Verdict.ERROR, "timed out")
        if "error: could not compile" in self.stderr:
            reason = "does not compile"
        lines = (self.stdout + self.stderr).splitlines()[-ERROR_LINES:]
        return Outcome(Verdict.ERROR, "\n".join([reason, *lines]))


def git(root: Path, *args: str) -> list[str]:
    command = ["git", "-C", str(root), *args]
    result = run_process(command, capture_output=True, text=True, check=True)
    return [line for line in result.stdout.split("\0") if line]


def repository(workspace: Path) -> Path:
    command = ["git", "-C", str(workspace), "rev-parse", "--show-toplevel"]
    return Path(run_process(command, capture_output=True, text=True, check=True).stdout.strip())


def write_newer_than_last_build(path: Path, content: bytes) -> None:
    """Cargo rebuilds only for a source newer than its last build, and a cached build can end in the
    same tick of the clock that stamps files. The system clock is finer than that tick.
    """
    path.write_bytes(content)
    now = time.time_ns()
    os.utime(path, ns=(now, now))


class ScratchCopy:
    """A copy of the repository whose files return to their snapshot before each run."""

    def __init__(self, workspace: Path, work: Path):
        root = repository(workspace)
        self.path = work / "copy"
        self.workspace = self.path / workspace.relative_to(root)
        names = git(root, "ls-files", "-z", "--cached", "--others", "--exclude-standard")
        self.snapshot = {
            name: (root / name).read_bytes() for name in names if (root / name).is_file()
        }

    def restore(self) -> None:
        for path in self.path.rglob("*"):
            if path.is_file() and path.relative_to(self.path).as_posix() not in self.snapshot:
                path.unlink()
        for name, content in self.snapshot.items():
            path = self.path / name
            if path.is_file() and path.read_bytes() == content:
                continue
            path.parent.mkdir(parents=True, exist_ok=True)
            write_newer_than_last_build(path, content)

    def apply(self, path: Path, mutant: Mutant, offset: int) -> None:
        text = path.read_text(encoding="utf-8")
        mutated = text[:offset] + mutant.new + text[offset + len(mutant.old) :]
        write_newer_than_last_build(path, mutated.encode())


def execute(
    command: list[str], directory: Path, environment: dict[str, str], timeout: int
) -> Output:
    process = start_process(
        command,
        cwd=directory,
        env=environment,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        errors="replace",
        start_new_session=True,
    )
    try:
        stdout, stderr = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        return Output(None, "", "")
    finally:
        if process.returncode is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.communicate()
    return Output(process.returncode, stdout, stderr)
