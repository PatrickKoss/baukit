"""How a script that starts containers ends on SIGHUP, SIGINT and SIGTERM."""

from __future__ import annotations

import signal
import subprocess
import sys
from typing import NoReturn

from process_runner import run_process

STOP_SIGNALS = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)


def stop(number: int, _: object) -> NoReturn:
    """Ends the script once; a further signal must not cut off what it removes on the way out."""
    for name in STOP_SIGNALS:
        signal.signal(name, signal.SIG_IGN)
    sys.exit(128 + number)


def end_on_stop_signals() -> None:
    for name in STOP_SIGNALS:
        signal.signal(name, stop)


def run_to_its_end(command: list[str], **options: object) -> subprocess.CompletedProcess:
    """Runs a removal that no stop signal cuts off. The signal ends the script right after it.

    The command gets a session of its own, because the docker client stops at a signal to the
    process group of the script even when the script ignores it.
    """
    blocked = signal.pthread_sigmask(signal.SIG_BLOCK, STOP_SIGNALS)
    try:
        return run_process(command, start_new_session=True, **options)
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, blocked)
