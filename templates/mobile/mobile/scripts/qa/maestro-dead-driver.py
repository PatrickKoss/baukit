"""Explain why Maestro lost its iOS driver, and tell whether the flow may run once more.

Usage: maestro-dead-driver.py SESSION_DIR

SESSION_DIR is one directory below .maestro/tests. Without a lost driver the exit code is 1.
Otherwise stderr gets the lost request, the driver's own last lines and the load of the host, and
stdout gets one word:

fresh     The driver's process is gone, no step of the flow has ended, and the lost request is one
          that Maestro sends before it launches the app. A repeat starts from the same state.
started   The driver's process is gone, and the flow may have changed something already.
unproven  A request got no answer, and nothing shows that the driver's process is gone.
"""

import os
import re
import sys
from pathlib import Path

USAGE_ERROR = 2
ARGUMENT_COUNT = 1
DRIVER_LINES = 8
LINE_WIDTH = 300
LOST_REQUEST = re.compile(r"Transport unreachable while processing (\w+), latching")
PORT_CLOSED = "Connection refused"
STEP_STARTED = re.compile(r" RUNNING$")
STEP_ENDED = re.compile(r" (COMPLETED|FAILED|SKIPPED|WARNED)$")
SETUP_STEP = re.compile(r": (Define variables|Apply configuration) [A-Z]+$")
REQUESTS_BEFORE_THE_LAUNCH = {"setPermissions", "terminateApp"}
DRIVER_FAILURE = re.compile(r": error: -\[|^Restarting after unexpected exit")


def read_lines(path: Path) -> list[str]:
    return path.read_text(encoding="utf-8", errors="replace").splitlines()


def driver_state(request: str, log: list[str], after_the_loss: list[str]) -> str:
    if not any(PORT_CLOSED in line for line in after_the_loss):
        return "unproven"
    steps = [line for line in log if not SETUP_STEP.search(line)]
    if any(STEP_ENDED.search(line) for line in steps):
        return "started"
    if request in REQUESTS_BEFORE_THE_LAUNCH:
        return "fresh"
    return "started" if any(STEP_STARTED.search(line) for line in steps) else "fresh"


def driver_ending(session: Path) -> list[str]:
    lines = [
        line for path in sorted(session.glob("xctest_runner_*.log")) for line in read_lines(path)
    ]
    failure = next((i for i, line in enumerate(lines) if DRIVER_FAILURE.search(line)), len(lines))
    ending = lines[: failure + 1][-DRIVER_LINES:]
    return [line.strip()[:LINE_WIDTH] for line in ending if line.strip()]


def report_lost_driver(session: Path, request: str, state: str) -> None:
    ended = "did not answer" if state == "unproven" else "died"
    one, five, fifteen = os.getloadavg()
    lines = [
        f"qa: Maestro's iOS driver {ended} during {request}",
        *(f"qa:   driver: {line}" for line in driver_ending(session)),
        f"qa:   host: load {one:.1f}, {five:.1f}, {fifteen:.1f} on {os.cpu_count()} cores",
    ]
    print("\n".join(lines), file=sys.stderr)


def main(arguments: list[str]) -> int:
    if len(arguments) != ARGUMENT_COUNT:
        print(f"usage: {sys.argv[0]} SESSION_DIR", file=sys.stderr)
        return USAGE_ERROR
    session = Path(arguments[0])
    maestro_log = session / "maestro.log"
    log = read_lines(maestro_log) if maestro_log.is_file() else []
    losses = ((n, lost) for n, line in enumerate(log) if (lost := LOST_REQUEST.search(line)))
    number, lost = next(losses, (0, None))
    if lost is None:
        return 1
    request = lost.group(1)
    state = driver_state(request, log, log[number:])
    report_lost_driver(session, request, state)
    print(state)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
