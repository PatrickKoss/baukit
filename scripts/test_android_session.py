import fcntl
import json
import os
import pty
import signal
import time
import unittest

import test_android_qa as qa
from process_runner import run_process, start_process

END_TIMEOUT_SECONDS = 20
LONG_AGO = 1_000_000
IDLE_SECONDS = 3600
MINUTE = 60

EMULATOR = """
trap 'exit 0' TERM
echo "{}" >> "$EVENTS"
touch "$ATTACHED"
while [[ -f "$ATTACHED" ]] && kill -0 "$TEST_RUNNER_PID"; do sleep 0.05; done
"""


class AndroidSessionTests(unittest.TestCase):
    """A start without BAUKIT_QA_DEVICE_OWNER_PID, as `make qa-android` runs it."""

    def setUp(self):
        qa.AndroidQaTests.setUp(self)
        self.prepare_start()
        self.executable(self.sdk / "emulator/emulator", EMULATOR)
        self.environment.pop("BAUKIT_QA_DEVICE_OWNER_PID")
        self.session = self.state / "android-session"
        self.lock = self.root / "xdg-cache/baukit/android-emulators.lock"
        self.addCleanup(self.end_session)

    executable = qa.AndroidQaTests.executable
    run_script = qa.AndroidQaTests.run_script
    prepare_start = qa.AndroidQaTests.prepare_start

    def end_session(self):
        self.attached.unlink(missing_ok=True)
        self.session.unlink(missing_ok=True)
        self.assert_ends(self.processes, "processes of the start still run")

    def processes(self):
        """The commands that name the test's folder. A waiter for the host lock creates it again."""
        listing = run_process(
            ["ps", "-axww", "-o", "args="], capture_output=True, text=True, check=True
        )
        return [command for command in listing.stdout.splitlines() if str(self.root) in command]

    def start(self, **settings):
        recipe = 'bash "$0" start || exit $?; exit 0'
        start = run_process(
            ["bash", "-c", recipe, str(self.scripts / "android-env.sh")],
            env={**self.environment, **settings},
            capture_output=True,
            text=True,
            timeout=qa.HANG_WATCHDOG_SECONDS,
            check=False,
            start_new_session=True,
        )
        self.assertEqual(start.returncode, 0, start.stderr)

    def lock_is_held(self):
        with self.lock.open("a+") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return True
        return False

    def assert_ends(self, condition, message):
        deadline = time.monotonic() + END_TIMEOUT_SECONDS
        while condition():
            self.assertLess(time.monotonic(), deadline, message)
            time.sleep(0.05)

    def assert_emulators_stop_and_lock_frees(self):
        self.assert_ends(self.attached.exists, "the emulator still runs")
        self.assert_ends(self.lock_is_held, "the host lock is still held")

    def assert_stays_up(self):
        time.sleep(1.5)
        self.assertTrue(self.attached.exists())
        self.assertTrue(self.lock_is_held())

    def test_the_host_lock_outlives_the_command_until_stop(self):
        self.start()
        self.assert_stays_up()
        owner = int(self.session.read_text())
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)
        self.assertFalse(self.lock_is_held())
        self.assertFalse(self.session.exists())
        self.assert_ends(lambda: qa.alive(owner), "the session process still runs")

    def test_a_restart_replaces_the_session(self):
        self.start()
        first = int(self.session.read_text())
        self.start()
        self.assert_ends(lambda: qa.alive(first), "the first session still runs")
        self.assert_stays_up()

    def test_an_exited_emulator_ends_the_session(self):
        self.start()
        self.attached.unlink()
        self.assert_ends(self.lock_is_held, "the host lock is still held")

    def test_without_a_terminal_an_unused_session_ends_and_a_used_one_stays(self):
        self.start()
        os.utime(self.session, (LONG_AGO, LONG_AGO))
        self.assert_emulators_stop_and_lock_frees()
        self.start()
        nearly_idle = time.time() - IDLE_SECONDS + MINUTE
        os.utime(self.session, (nearly_idle, nearly_idle))
        check = self.run_script("android-env.sh", "check")
        self.assertEqual(check.returncode, 0, check.stderr)
        self.assertGreater(self.session.stat().st_mtime, nearly_idle + MINUTE)
        self.assert_stays_up()

    def test_a_start_that_waits_for_the_host_is_not_idle(self):
        self.lock.parent.mkdir(parents=True, exist_ok=True)
        with self.lock.open("a+") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            lock.write(json.dumps({"state_dir": "/another/project"}))
            lock.flush()
            start = start_process(
                ["bash", str(self.scripts / "android-env.sh"), "start"],
                env={
                    **self.environment,
                    "BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS": "60",
                    "BAUKIT_QA_ANDROID_POOL_LEASE_TTL_SECONDS": "1",
                },
                start_new_session=True,
            )
            self.addCleanup(start.wait)
            self.addCleanup(start.kill)
            self.assert_ends(lambda: not self.session.exists(), "the session did not start")
            time.sleep(4)
            self.assertTrue(self.session.exists())
            self.assertIsNone(start.poll())
        start.kill()

    def test_a_closed_terminal_ends_the_session_and_idle_time_does_not(self):
        command = f"bash {self.scripts}/android-env.sh start; echo $? > {self.root}/status; read -r"
        terminal, child_terminal = pty.openpty()
        self.addCleanup(os.close, terminal)
        shell = start_process(
            ["setsid", "--ctty", "bash", "-c", command],
            env=self.environment,
            stdin=child_terminal,
            stdout=child_terminal,
            stderr=child_terminal,
        )
        self.addCleanup(shell.wait)
        self.addCleanup(shell.kill)
        os.close(child_terminal)
        status = self.root / "status"
        self.assert_ends(lambda: not status.exists(), "the start did not finish")
        self.assertEqual(status.read_text().strip(), "0")
        os.utime(self.session, (LONG_AGO, LONG_AGO))
        self.assert_stays_up()
        shell.send_signal(signal.SIGKILL)
        self.assert_emulators_stop_and_lock_frees()

    def test_a_killed_start_frees_the_lock(self):
        self.executable(self.scripts / "services.sh", "exit 0\n")
        start = start_process(
            ["bash", str(self.scripts / "android-env.sh"), "start"],
            env={**self.environment, "FAILURE": "keyboard", "BAUKIT_QA_POLL_SECONDS": "1"},
        )
        self.addCleanup(start.wait)
        self.addCleanup(start.kill)
        self.assert_ends(lambda: not self.attached.exists(), "the emulator did not start")
        start.kill()
        start.wait()
        self.assert_emulators_stop_and_lock_frees()


if __name__ == "__main__":
    unittest.main()
