"""Tells the gate what a step checked. Outside a gate step it does nothing."""

import os
from pathlib import Path

COUNTS_VARIABLE = "BAUKIT_GATE_COUNTS"


def note(record: str) -> None:
    """Writes one record such as `checked 12 files`; gate_counts.py lists the kinds."""
    path = os.environ.get(COUNTS_VARIABLE)
    if path:
        with Path(path).open("a", encoding="utf-8") as output:
            output.write(f"{record}\n")


def environment_without_counts() -> dict[str, str]:
    """The environment for tests that may run gate scripts, which must not count for this step."""
    return {name: value for name, value in os.environ.items() if name != COUNTS_VARIABLE}
