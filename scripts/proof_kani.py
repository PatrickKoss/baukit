"""Read the log of a `cargo kani` run."""

from __future__ import annotations

import re
from dataclasses import dataclass

HARNESS = re.compile(r"^Checking harness (?P<path>\S+?)\.\.\.$", re.MULTILINE)
COVERS = re.compile(
    r"^ \*\* (?P<reached>\d+) of (?P<total>\d+) cover properties satisfied", re.MULTILINE
)
FAILED_CHECK = re.compile(r"^Failed Checks: (?P<description>.*)$", re.MULTILINE)
SUCCESS = re.compile(r"^VERIFICATION:- SUCCESSFUL", re.MULTILINE)
# The harness needs a higher unwind bound. That says nothing about the property.
UNWINDING = "unwinding assertion"


@dataclass(frozen=True)
class HarnessRun:
    name: str
    verified: bool
    failed_checks: tuple[str, ...]
    covers_reached: int
    covers: int

    @property
    def refuted(self) -> bool:
        return any(not check.startswith(UNWINDING) for check in self.failed_checks)

    @property
    def vacuity(self) -> str | None:
        """Why the harness may have checked nothing, or None."""
        if self.covers == 0:
            return "no `kani::cover!`"
        if self.covers_reached < self.covers:
            return f"only {self.covers_reached} of {self.covers} `kani::cover!` reached"
        return None


def parse(log: str) -> list[HarnessRun]:
    _, *pieces = HARNESS.split(log)
    runs = []
    for path, output in zip(pieces[::2], pieces[1::2], strict=True):
        covers = COVERS.search(output)
        runs.append(
            HarnessRun(
                path.rsplit("::", 1)[-1],
                bool(SUCCESS.search(output)),
                tuple(found["description"] for found in FAILED_CHECK.finditer(output)),
                int(covers["reached"]) if covers else 0,
                int(covers["total"]) if covers else 0,
            )
        )
    return runs


def log_errors(expected: list[str], log: str) -> list[str]:
    """Harnesses of `expected` that the run did not verify, or verified vacuously."""
    runs = {run.name: run for run in parse(log)}
    errors = []
    for name in expected:
        run = runs.get(name)
        if run is None:
            errors.append(f"{name}: Kani did not run it, is its feature in kani_features?")
        elif not run.verified:
            errors.append(f"{name}: not verified")
        elif run.vacuity:
            errors.append(f"{name}: {run.vacuity}")
    return errors
