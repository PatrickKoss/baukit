#!/usr/bin/env python3
"""Runs a command of the trace suite and stops it once when the suite dies.

Linux sends the parent-death signal of `setpriv --pdeathsig` once for every thread of the suite
that ends. Bash drops its EXIT trap when a second SIGTERM follows the first, and the containers of
the run would stay. So the suite sets SIGUSR1 as that signal, and this process sends one SIGTERM to
its group.
"""

from __future__ import annotations

import os
import signal
import subprocess
import sys

from process_runner import start_process

POLL_SECONDS = 0.1
SIGNAL_EXIT = 128


def main(command: list[str]) -> int:
    parent_died = False

    def note_death(_number: int, _frame: object) -> None:
        nonlocal parent_died
        parent_died = True

    signal.signal(signal.SIGUSR1, note_death)
    # The command gets the SIGTERM of the group too, and this process returns its status.
    signal.signal(signal.SIGTERM, lambda _number, _frame: None)
    process = start_process(command)
    stopped = False
    while True:
        try:
            status = process.wait(timeout=POLL_SECONDS)
        except subprocess.TimeoutExpired:
            if parent_died and not stopped:
                stopped = True
                os.killpg(0, signal.SIGTERM)
        else:
            return status if status >= 0 else SIGNAL_EXIT - status


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
