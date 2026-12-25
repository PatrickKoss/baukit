#!/usr/bin/env python3

import contextlib
import importlib.util
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
import unittest.mock
from collections.abc import Iterator
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("process_runner.py")
SPEC = importlib.util.spec_from_file_location("process_runner", SCRIPT)
if SPEC is None or SPEC.loader is None:
    raise RuntimeError(f"cannot load {SCRIPT}")
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)
run_process = MODULE.run_process
start_process = MODULE.start_process

SLEEP_SECONDS = 60
TIMEOUT_SECONDS = 0.5
FAILURE_CODE = 3
GRANDCHILD_TIMEOUT_SECONDS = 2
END_SECONDS = 5
STOPPED = 128 + signal.SIGTERM
BLOCKED_SECONDS = 10


def python(code: str) -> list[str]:
    return [sys.executable, "-c", code]


def is_running(pid: int) -> bool:
    listing = run_process(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True)
    state = listing.stdout.strip()
    return bool(state) and not state.startswith("Z")


def ends_in_time(pid: int) -> bool:
    gives_up = time.monotonic() + END_SECONDS
    while is_running(pid):
        if time.monotonic() > gives_up:
            return False
        time.sleep(0.02)
    return True


def exit_on_stop(number: int, _frame: object) -> None:
    raise SystemExit(128 + number)


def blocked(_number: int, _frame: object) -> None:
    raise AssertionError(f"still blocked after {BLOCKED_SECONDS} s")


def kill(pid: int) -> None:
    with contextlib.suppress(ProcessLookupError):
        os.kill(pid, signal.SIGKILL)


class StopsWhenLocked:
    """The lock of a process. A stop signal arrives right after it is taken for the first time."""

    def __init__(self, lock: contextlib.AbstractContextManager) -> None:
        self.lock = lock
        self.arrived = False

    def acquire(self, *arguments: object) -> bool:
        taken = self.lock.acquire(*arguments)
        if taken and not self.arrived:
            self.arrived = True
            os.kill(os.getpid(), signal.SIGTERM)
        return taken

    def release(self) -> None:
        self.lock.release()

    def __enter__(self) -> bool:
        return self.acquire()

    def __exit__(self, *_: object) -> None:
        self.release()


class StoppedWhenLocked(subprocess.Popen):
    def _execute_child(self, *arguments: object) -> None:
        super()._execute_child(*arguments)
        self._waitpid_lock = StopsWhenLocked(self._waitpid_lock)


class StoppedAtTheStart(subprocess.Popen):
    """A stop signal arrives when the child runs and nobody has its Popen yet."""

    def _execute_child(self, *arguments: object) -> None:
        super()._execute_child(*arguments)
        os.kill(os.getpid(), signal.SIGTERM)


class StopSignalCase(unittest.TestCase):
    """A test whose code gets stop signals. It fails when the code blocks."""

    def setUp(self) -> None:
        for number, handler in ((signal.SIGTERM, exit_on_stop), (signal.SIGALRM, blocked)):
            self.addCleanup(signal.signal, number, signal.signal(number, handler))
        signal.setitimer(signal.ITIMER_REAL, BLOCKED_SECONDS, BLOCKED_SECONDS)
        self.addCleanup(signal.setitimer, signal.ITIMER_REAL, 0)

    @contextlib.contextmanager
    def ends_its_child(self, kind: type[subprocess.Popen]) -> Iterator[None]:
        """The block starts a child of this kind, gets the stop signal and leaves no child."""
        pids = []

        class Recorded(kind):
            def _execute_child(self, *arguments: object) -> None:
                try:
                    super()._execute_child(*arguments)
                finally:
                    pids.append(self.pid)

        with (
            unittest.mock.patch.object(subprocess, "Popen", Recorded),
            self.assertRaises(SystemExit) as stopped,
        ):
            yield
        for pid in pids:
            self.addCleanup(kill, pid)
        self.assertEqual(stopped.exception.code, STOPPED)
        self.assertEqual([pid for pid in pids if is_running(pid)], [])


class StopSignalTest(StopSignalCase):
    def test_a_stop_while_the_process_is_locked_ends_a_run_with_a_timeout(self) -> None:
        code = f"import os, time; os.close(1); os.close(2); time.sleep({SLEEP_SECONDS})"
        for options in ({}, {"start_new_session": True}, {"capture_output": True}):
            with self.subTest(options), self.ends_its_child(StoppedWhenLocked):
                run_process(python(code), timeout=SLEEP_SECONDS, **options)

    def test_a_second_stop_while_the_first_one_ends_the_process(self) -> None:
        with (
            self.ends_its_child(StoppedWhenLocked),
            MODULE.running_process(python(f"import time; time.sleep({SLEEP_SECONDS})")),
        ):
            raise ValueError

    def test_a_stop_while_the_process_starts_ends_it(self) -> None:
        with self.ends_its_child(StoppedAtTheStart):
            run_process(python(f"import time; time.sleep({SLEEP_SECONDS})"))

    def sleeper(self, kind: type[subprocess.Popen] = subprocess.Popen) -> subprocess.Popen:
        with unittest.mock.patch.object(subprocess, "Popen", kind):
            process = start_process(python(f"import time; time.sleep({SLEEP_SECONDS})"))
        self.addCleanup(kill, process.pid)
        return process

    def test_a_process_that_was_locked_at_a_stop_can_still_be_waited_for(self) -> None:
        process = self.sleeper(StoppedWhenLocked)
        with self.assertRaises(SystemExit):
            MODULE.wait_for_end(process)
        process.terminate()
        self.assertEqual(MODULE.wait_for_end(process), -signal.SIGTERM)

    def test_a_process_whose_lock_stayed_taken_ends(self) -> None:
        process = self.sleeper(StoppedWhenLocked)
        with self.assertRaises(SystemExit):
            process.wait(SLEEP_SECONDS)
        MODULE.end_now(process)
        self.assertEqual(process.wait(), -signal.SIGKILL)

    def test_a_child_that_starts_while_the_signals_are_held_can_be_stopped(self) -> None:
        with MODULE.stop_signals_held():
            process = self.sleeper()
        process.terminate()
        self.assertEqual(MODULE.wait_for_end(process), -signal.SIGTERM)

    def test_the_block_runs_to_its_end_before_the_handler(self) -> None:
        reached = []
        with self.assertRaises(SystemExit), MODULE.stop_signals_held():
            os.kill(os.getpid(), signal.SIGTERM)
            reached.append(True)
        self.assertEqual(reached, [True])
        self.assertIs(signal.getsignal(signal.SIGTERM), exit_on_stop)


class RunningProcessTest(unittest.TestCase):
    def test_a_failing_block_stops_the_process_and_kills_what_is_left(self) -> None:
        code = (
            "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
            f"print('ready', flush=True); time.sleep({SLEEP_SECONDS})"
        )
        with (
            self.assertRaises(ValueError),
            MODULE.running_process(
                python(code), subprocess.Popen.terminate, stdout=subprocess.PIPE
            ) as process,
        ):
            process.stdout.readline()
            raise ValueError
        self.assertEqual(process.returncode, -signal.SIGKILL)
        self.assertTrue(process.stdout.closed)

    def test_the_process_has_ended_after_the_block(self) -> None:
        with MODULE.running_process(python(f"raise SystemExit({FAILURE_CODE})")) as process:
            pass
        self.assertEqual(process.returncode, FAILURE_CODE)


class RunProcessTest(unittest.TestCase):
    def test_returns_the_completed_process(self) -> None:
        completed = run_process(python("pass"))

        self.assertEqual(completed.returncode, 0)
        self.assertIsNone(completed.stdout)

    def test_check_raises_on_a_failing_exit(self) -> None:
        code = f"raise SystemExit({FAILURE_CODE})"

        with self.assertRaises(subprocess.CalledProcessError) as raised:
            run_process(python(code), check=True)

        self.assertEqual(raised.exception.returncode, FAILURE_CODE)

    def test_a_failing_exit_is_returned_without_check(self) -> None:
        completed = run_process(python(f"raise SystemExit({FAILURE_CODE})"))

        self.assertEqual(completed.returncode, FAILURE_CODE)

    def test_capture_output_with_text_returns_strings(self) -> None:
        code = "import sys; print('out'); print('err', file=sys.stderr)"

        completed = run_process(python(code), capture_output=True, text=True)

        self.assertEqual(completed.stdout, "out\n")
        self.assertEqual(completed.stderr, "err\n")

    def test_check_carries_the_captured_output(self) -> None:
        code = f"print('boom'); raise SystemExit({FAILURE_CODE})"

        with self.assertRaises(subprocess.CalledProcessError) as raised:
            run_process(python(code), check=True, capture_output=True, text=True)

        self.assertEqual(raised.exception.output, "boom\n")

    def test_input_reaches_stdin(self) -> None:
        code = "import sys; print(sys.stdin.read().upper(), end='')"

        completed = run_process(python(code), input="hello", capture_output=True, text=True)

        self.assertEqual(completed.stdout, "HELLO")

    def test_timeout_kills_the_child_and_raises(self) -> None:
        code = f"import time; time.sleep({SLEEP_SECONDS})"

        with self.assertRaises(subprocess.TimeoutExpired):
            run_process(python(code), timeout=TIMEOUT_SECONDS)

    def grandchild_after_a_timeout(self, **options) -> int:
        """The pid of a process that the child started before its time was up."""
        with tempfile.TemporaryDirectory() as directory:
            pid_file = Path(directory) / "pid"
            code = (
                "import pathlib, subprocess, sys; "
                f"child = subprocess.Popen({python(f'import time; time.sleep({SLEEP_SECONDS})')!r}, "
                f"**{options!r}); "
                f"pathlib.Path({str(pid_file)!r}).write_text(str(child.pid)); child.wait()"
            )
            with self.assertRaises(subprocess.TimeoutExpired):
                run_process(python(code), timeout=GRANDCHILD_TIMEOUT_SECONDS)
            pid = int(pid_file.read_text())
        self.addCleanup(kill, pid)
        return pid

    def test_timeout_ends_what_the_child_started(self) -> None:
        self.assertTrue(ends_in_time(self.grandchild_after_a_timeout()))

    def test_timeout_spares_a_process_in_a_session_of_its_own(self) -> None:
        self.assertTrue(is_running(self.grandchild_after_a_timeout(start_new_session=True)))

    def test_a_missing_executable_exits_with_a_message(self) -> None:
        with self.assertRaises(SystemExit) as raised:
            run_process(["baukit-no-such-executable"])

        self.assertEqual(str(raised.exception), "baukit-no-such-executable is not on PATH")


class StartProcessTest(unittest.TestCase):
    def test_returns_a_live_popen(self) -> None:
        code = f"import time; time.sleep({SLEEP_SECONDS})"

        process = start_process(python(code))
        try:
            self.assertIsInstance(process, subprocess.Popen)
            self.assertIsNone(process.poll())
        finally:
            process.kill()
            process.wait()

    def test_passes_options_to_popen(self) -> None:
        process = start_process(python("print('piped')"), stdout=subprocess.PIPE, text=True)
        with process:
            self.assertEqual(process.communicate()[0], "piped\n")

    def test_a_missing_executable_exits_with_a_message(self) -> None:
        with self.assertRaises(SystemExit):
            start_process(["baukit-no-such-executable"])


if __name__ == "__main__":
    unittest.main()
