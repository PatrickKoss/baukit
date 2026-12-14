"""A stopped migrations step removes its PostgreSQL container."""

import os
import signal
import sys
import tempfile
import time
import unittest
from pathlib import Path

from process_runner import start_process

SCRIPT = Path(__file__).resolve().parent / "check-migrations.py"
WAIT_SECONDS = 20
DOCKER = """#!/bin/sh
echo "$*" >> "$DOCKER_STATE/calls"
case $1 in
  run) echo id; [ ! -f "$DOCKER_STATE/run-hangs" ] || sleep 60 ;;
  exec) sleep 60 ;;
esac
"""


class StoppedStepTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.state = Path(directory.name)
        docker = self.state / "docker"
        docker.write_text(DOCKER)
        docker.chmod(0o755)

    def calls(self) -> list[str]:
        path = self.state / "calls"
        return path.read_text().splitlines() if path.exists() else []

    def stop_during(self, call: str) -> None:
        environment = {
            **os.environ,
            "PATH": f"{self.state}{os.pathsep}{os.environ['PATH']}",
            "DOCKER_STATE": str(self.state),
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        command = [sys.executable, str(SCRIPT), "double-apply"]
        with start_process(command, env=environment) as process:
            gives_up = time.monotonic() + WAIT_SECONDS
            while not any(line.startswith(call) for line in self.calls()):
                self.assertLess(time.monotonic(), gives_up, f"docker {call} was not called")
                time.sleep(0.05)
            process.send_signal(signal.SIGTERM)
            self.assertEqual(process.wait(WAIT_SECONDS), 128 + signal.SIGTERM)
        started = self.calls()[0].split()
        name = started[started.index("--name") + 1]
        self.assertEqual(self.calls()[-1], f"rm -f {name}")

    def test_a_stop_while_the_server_runs_removes_it(self) -> None:
        self.stop_during("exec")

    def test_a_stop_while_the_server_starts_removes_it(self) -> None:
        (self.state / "run-hangs").touch()
        self.stop_during("run")


if __name__ == "__main__":
    unittest.main()
