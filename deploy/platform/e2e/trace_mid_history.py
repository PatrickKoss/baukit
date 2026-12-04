"""Moves SyncPull traces that start after an API eviction out of a trace directory.

SyncPullTrace starts with an empty owner, and the tracer numbers rows per process, so it can only
check a process that saw the owner's first write. EVICTED lists the pods `trace-fixture.sh evict`
removed first. A trace file moves to LEFT_OUT only when another pod wrote it and its first line is
not older than the last revision the evicted pods wrote. Every other file stays and must be
accepted.
"""

from __future__ import annotations

import json
import shutil
import sys
from pathlib import Path

ARGUMENTS = 3


def starts_after(line: str, last: int) -> bool:
    """A later process writes a revision above the last one, or pulls up to at least that one."""
    state = json.loads(line)["state"]
    return state.get("counter", 0) > last or state.get("hi", 0) >= last


def mid_history(traces: Path, evicted: list[str]) -> list[Path]:
    """The trace files to leave out of the SyncPull check."""
    files = {path: path.read_text().splitlines() for path in traces.glob("SyncPull/*.ndjson")}
    prefixes = tuple(f"api-{pod}-" for pod in evicted)
    complete = {path for path in files if path.name.startswith(prefixes)}
    states = [json.loads(line)["state"] for path in complete for line in files[path]]
    last = max((state.get("counter", 0) for state in states), default=0)
    if last == 0:
        return []
    return sorted(
        path
        for path, lines in files.items()
        if path not in complete and lines and starts_after(lines[0], last)
    )


def main(argv: list[str]) -> int:
    if len(argv) != ARGUMENTS:
        print("usage: trace_mid_history.py TRACES EVICTED LEFT_OUT", file=sys.stderr)
        return 2
    traces, evicted, left_out = map(Path, argv)
    if not evicted.exists():
        return 0
    for path in mid_history(traces, evicted.read_text().split()):
        lines = len(path.read_text().splitlines())
        left_out.mkdir(parents=True, exist_ok=True)
        shutil.move(path, left_out / path.name)
        print(f"left out {path.name}: its process started mid-history (SyncPull lines: {lines})")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
