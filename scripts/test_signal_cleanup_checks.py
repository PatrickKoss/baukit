"""A hangup ends the model checks and the fuzzing with everything they started."""

from __future__ import annotations

import os
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

from process_runner import start_process

ROOT = Path(__file__).resolve().parents[1]
WAIT_SECONDS = 30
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

    def left_after_a_hangup(self, name: str, command: list[str]) -> list[str]:
        temporary = Path(tempfile.mkdtemp(dir=self.root))
        pids = self.root / f"{temporary.name}.pids"
        if command[-1] == "--one":
            traces = sorted((self.root / "models").glob("*/traces/*.ndjson"))
            command = [*command, str(traces[0])]
        environment = {
            "PATH": f"{self.root / 'bin'}:/usr/bin:/bin",
            "TMPDIR": str(temporary),
            "PIDS": str(pids),
            "TLA2TOOLS_JAR": str(self.root / "tla.jar"),
            "APALACHE_JAR": str(self.root / "tla.jar"),
            "TRACE_CHECK_CACHE_DIR": str(self.root / "cache"),
        }
        with start_process(
            ["sh", *command],
            cwd=self.root,
            env=environment,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        ) as process:
            gives_up = time.monotonic() + WAIT_SECONDS
            while not (pids.exists() and pids.read_text()):
                self.assertLess(time.monotonic(), gives_up, f"{name} started nothing")
                time.sleep(0.05)
            os.killpg(process.pid, signal.SIGHUP)
            self.assertEqual(process.wait(WAIT_SECONDS), 128 + signal.SIGHUP)
        running = [pid for pid in pids.read_text().split() if Path(f"/proc/{pid}").exists()]
        return [path.name for path in temporary.iterdir()] + running

    def test_a_hangup_leaves_no_process_and_no_folder(self) -> None:
        for name, command in COMMANDS.items():
            with self.subTest(name):
                self.assertEqual(self.left_after_a_hangup(name, command), [])


if __name__ == "__main__":
    unittest.main()
