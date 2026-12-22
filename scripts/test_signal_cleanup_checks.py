"""A hangup ends the model checks and the fuzzing with everything they started."""

from __future__ import annotations

import os
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
from functools import partial
from pathlib import Path

from fork_stops import (
    ForkStop,
    Stopped,
    assert_stopped_at_each_fork,
    build_library,
    end_session,
    needs_a_preloaded_library,
    preloaded,
    wait_for_the_end,
)
from process_runner import start_process

ROOT = Path(__file__).resolve().parents[1]
WAIT_SECONDS = 30
MODELS = ("BffSessionFamily", "ClientAccountSwitch")
MODEL_WITH_AN_INVARIANT = "JobLease"
RUNS_LONG = """#!/bin/sh
echo $$ >> "$PIDS"
exec sleep 60
"""
FAKE_CARGO = """#!/bin/sh
case "$2 ${3:-}" in
  "fuzz list") echo alpha ;;
  "fuzz run") echo $$ >> "$PIDS"; exec sleep 60 ;;
esac
"""
COMMANDS = {
    "check.sh": ["models/check.sh"],
    "apalache.sh": ["models/apalache.sh"],
    "trace-check.sh": ["models/trace-check.sh"],
    "trace-check.sh --one": ["models/trace-check.sh", "--one"],
    "fuzz.sh": ["scripts/fuzz.sh", "alpha"],
}


class HangupTest(unittest.TestCase):
    def setUp(self) -> None:
        self.addCleanup(signal.signal, signal.SIGHUP, signal.signal(signal.SIGHUP, signal.SIG_DFL))
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        shutil.copytree(ROOT / "models", self.root / "models")
        (self.root / "rust/fuzz").mkdir(parents=True)
        (self.root / "scripts").mkdir()
        for name in ("fuzz.sh", "trace_to_tla.py"):
            shutil.copy(ROOT / "scripts" / name, self.root / "scripts")
        (self.root / "tla.jar").touch()
        for name, text in (
            ("java", RUNS_LONG),
            ("javac", "#!/bin/sh\n"),
            ("rustc", "#!/bin/sh\necho 'host: x86_64-unknown-linux-gnu'\n"),
            ("cargo", FAKE_CARGO),
        ):
            path = self.root / "bin" / name
            path.parent.mkdir(exist_ok=True)
            path.write_text(text)
            path.chmod(0o755)

    def command_in(self, temporary: Path, command: list[str]) -> list[str]:
        if command[-1] == "--one":
            traces = sorted((self.root / "models").glob("*/traces/*.ndjson"))
            command = [*command, str(traces[0])]
        settings = {
            "PATH": f"{self.root / 'bin'}:/usr/bin:/bin",
            "TMPDIR": temporary,
            "PIDS": pids_of(temporary),
            "TLA2TOOLS_JAR": self.root / "tla.jar",
            "APALACHE_JAR": self.root / "tla.jar",
            "TRACE_CHECK_CACHE_DIR": f"{temporary}.cache",
        }
        return ["env", *(f"{name}={value}" for name, value in settings.items()), "sh", *command]

    def start(self, command: list[str]) -> subprocess.Popen:
        return start_process(
            command,
            cwd=self.root,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )

    def left_after_a_hangup(self, name: str, command: list[str]) -> list[str]:
        temporary = Path(tempfile.mkdtemp(dir=self.root))
        pids = pids_of(temporary)
        process = self.start(self.command_in(temporary, command))
        try:
            gives_up = time.monotonic() + WAIT_SECONDS
            while not (pids.exists() and pids.read_text()):
                self.assertLess(time.monotonic(), gives_up, f"{name} started nothing")
                time.sleep(0.05)
            os.killpg(process.pid, signal.SIGHUP)
            self.assertEqual(process.wait(WAIT_SECONDS), 128 + signal.SIGHUP)
            running = [pid for pid in pids.read_text().split() if Path(f"/proc/{pid}").exists()]
        finally:
            end_session(process)
        return [path.name for path in temporary.iterdir()] + running

    def stopped_at_a_fork(
        self, library: Path, command: list[str], stop: ForkStop
    ) -> Stopped | None:
        temporary = Path(tempfile.mkdtemp(dir=self.root))
        forks = Path(f"{temporary}.forks")
        *environment, shell = self.command_in(temporary, command)[: -len(command)]
        started = [*environment, *preloaded(library, forks, stop, [shell, *command])]
        return wait_for_the_end(
            self.start(started),
            forks,
            stop,
            lambda: [path.name for path in temporary.iterdir()],
        )

    def test_a_hangup_leaves_no_process_and_no_folder(self) -> None:
        for name, command in COMMANDS.items():
            with self.subTest(name):
                self.assertEqual(self.left_after_a_hangup(name, command), [])

    @needs_a_preloaded_library
    def test_a_hangup_right_after_any_fork_leaves_no_process_and_no_folder(self) -> None:
        library = build_library(self.root)
        trace = str(sorted((self.root / "models").glob("*/traces/*.ndjson"))[0])
        commands = {
            "check.sh": ["models/check.sh", *MODELS],
            "apalache.sh": ["models/apalache.sh", MODEL_WITH_AN_INVARIANT],
            "trace-check.sh": ["models/trace-check.sh", trace],
            "trace-check.sh --one": ["models/trace-check.sh", "--one", trace],
            "fuzz.sh": ["scripts/fuzz.sh", "alpha"],
        }
        for name, command in commands.items():
            with self.subTest(name):
                assert_stopped_at_each_fork(self, partial(self.stopped_at_a_fork, library, command))


def pids_of(temporary: Path) -> Path:
    return Path(f"{temporary}.pids")


if __name__ == "__main__":
    unittest.main()
