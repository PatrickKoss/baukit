import fcntl
import importlib.util
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

import test_android_qa as qa
from process_runner import run_process, start_process

RELEASE_TIMEOUT_SECONDS = 10
SPEC = importlib.util.spec_from_file_location(
    "android_host_lock", qa.TEMPLATES / "scripts/qa/android-host-lock.py"
)
HOST_LOCK = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = HOST_LOCK
SPEC.loader.exec_module(HOST_LOCK)


def end_holder(test, path):
    """The holder of the lock writes to the project of the test, so it ends before that goes."""
    holder = json.loads(path.read_text() or "{}") if path.exists() else {}
    pid = int(holder.get("pid", 0))
    if not pid or HOST_LOCK.start_of(pid) != holder["started"]:
        return
    os.kill(pid, signal.SIGTERM)
    deadline = time.monotonic() + RELEASE_TIMEOUT_SECONDS
    while qa.process_running(pid):
        test.assertLess(time.monotonic(), deadline, f"the holder {pid} runs on")
        time.sleep(0.05)


class AndroidHostLockTests(unittest.TestCase):
    def setUp(self):
        qa.AndroidQaTests.setUp(self)
        self.prepare_start()
        self.owner = qa.start_sleeper(self)
        self.addCleanup(end_holder, self, self.root / "xdg-cache/baukit/android-emulators.lock")
        self.addCleanup(self.stop_owner)

    executable = qa.AndroidQaTests.executable
    run_script = qa.AndroidQaTests.run_script
    prepare_start = qa.AndroidQaTests.prepare_start

    def stop_owner(self):
        self.owner.kill()
        self.owner.wait()

    def android(self, project, action, **overrides):
        return self.run_script(
            "android-env.sh",
            action,
            **{
                "BAUKIT_QA_STATE_DIR": str(self.root / project),
                "QA_STATE": str(self.root / project),
                "BAUKIT_QA_DEVICE_OWNER_PID": str(self.owner.pid),
                "BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS": "0",
                **overrides,
            },
        )

    def assert_blocked(self, project, holder):
        boot = self.android(project, "boot")
        self.assertEqual(boot.returncode, 1, boot.stderr)
        self.assertIn(f"the Android emulators of {self.root / holder} (pid ", boot.stderr)

    def assert_boots(self, project):
        deadline = time.monotonic() + RELEASE_TIMEOUT_SECONDS
        while (boot := self.android(project, "boot")).returncode:
            self.assertLess(time.monotonic(), deadline, boot.stderr)
            self.attached.unlink(missing_ok=True)
        self.assertIn("Android emulators booted", boot.stdout)

    def test_a_second_project_boots_only_after_the_first_stopped(self):
        self.assert_boots("project-a")
        self.assert_blocked("project-b", "project-a")
        stop = self.android("project-a", "stop")
        self.assertEqual(stop.returncode, 0, stop.stderr)
        self.attached.unlink(missing_ok=True)
        boot = self.android("project-b", "boot")
        self.assertEqual(boot.returncode, 0, boot.stderr)

    def test_a_project_boots_again_while_it_holds_the_lock(self):
        self.assert_boots("project-a")
        self.assert_boots("project-a")

    def test_a_stop_leaves_the_lock_of_another_project_alone(self):
        self.assert_boots("project-a")
        self.assertEqual(self.android("project-b", "stop").returncode, 0)
        self.assert_blocked("project-b", "project-a")

    def test_a_killed_owner_frees_the_lock(self):
        self.assert_boots("project-a")
        os.kill(self.owner.pid, signal.SIGKILL)
        self.owner.wait()
        self.attached.unlink(missing_ok=True)
        self.owner = qa.start_sleeper(self)
        self.assert_boots("project-b")

    def test_a_failed_boot_frees_the_lock(self):
        failed = self.android("project-a", "start", FAILURE="install")
        self.assertNotEqual(failed.returncode, 0)
        self.attached.unlink(missing_ok=True)
        boot = self.android("project-b", "boot")
        self.assertEqual(boot.returncode, 0, boot.stderr)


class HostLockCommandTests(unittest.TestCase):
    def setUp(self):
        qa.AndroidQaTests.setUp(self)
        self.lock = self.root / "android-emulators.lock"

    executable = qa.AndroidQaTests.executable

    def command(self, *arguments, **options):
        script = str(qa.TEMPLATES / "scripts/qa/android-host-lock.py")
        return [sys.executable, script, *arguments], options

    def acquire(self, owner, wait="0", **options):
        command, options = self.command(
            "acquire", str(self.lock), str(owner), str(self.state), wait, **options
        )
        options.setdefault("timeout", RELEASE_TIMEOUT_SECONDS)
        return run_process(command, capture_output=True, text=True, check=False, **options)

    def release(self):
        command, _ = self.command("release", str(self.lock), str(self.state))
        return run_process(command, capture_output=True, text=True, check=False)

    def await_free(self, path):
        with path.open("a") as lock:
            deadline = time.monotonic() + RELEASE_TIMEOUT_SECONDS
            while True:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    return
                except BlockingIOError:
                    self.assertLess(time.monotonic(), deadline, f"{path} stays locked")
                    time.sleep(0.1)

    def test_an_emulator_of_a_deleted_project_that_ignores_a_polite_signal_ends(self):
        with tempfile.TemporaryDirectory() as directory:
            state = HOST_LOCK.StateDirectory(directory)
            self.addCleanup(os.close, state.descriptor)
            renderer = Path(directory, "renderer")
            renderer.mkdir()
            ignoring = "import signal; signal.signal(15, signal.SIG_IGN); print(flush=True)"
            program = f"{ignoring}\n{qa.until_the_runner_ends()}"
            emulator = start_process(
                [sys.executable, "-c", program, "-avd", "qa"],
                cwd=renderer,
                stdout=subprocess.PIPE,
            )
            self.addCleanup(emulator.stdout.close)
            self.addCleanup(emulator.wait)
            self.addCleanup(emulator.kill)
            emulator.stdout.readline()
        with patch.object(HOST_LOCK, "TERM_SECONDS", 0):
            state.kill_emulators()
        self.assertEqual(emulator.wait(RELEASE_TIMEOUT_SECONDS), -signal.SIGKILL)

    def test_an_emulator_that_ends_after_the_first_look_at_its_folder_is_no_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            state = HOST_LOCK.StateDirectory(directory)
            self.addCleanup(os.close, state.descriptor)
            renderer = Path(directory, "renderer")
            renderer.mkdir()
            emulator = qa.start_sleeper(self, "-avd", "qa", cwd=renderer)
        folder, looks = Path(f"/proc/{emulator.pid}/cwd"), []
        read = os.readlink

        def readlink(path):
            looks.extend([path] if Path(path) == folder else [])
            if len(looks) > 1:
                raise FileNotFoundError(path)
            return read(path)

        with patch.object(HOST_LOCK.os, "readlink", readlink):
            self.assertEqual(state.emulators(), [emulator.pid])

    def held_with_failures(self, failures, state_dir, messages=("unexpected",)):
        """A holder in a child process of the test, whose first looks at its owner fail."""
        alive, looks, runner = HOST_LOCK.Owner.alive, [], os.getpid()

        def failing(owner):
            looks.append(owner)
            if len(looks) <= failures and os.getppid() == runner:
                raise RuntimeError(messages[len(looks) % len(messages)])
            return alive(owner)

        owner = qa.start_sleeper(self)
        with (
            HOST_LOCK.open_lock(self.lock) as lock,
            patch.object(HOST_LOCK.Owner, "alive", failing),
            patch.object(HOST_LOCK, "POLL_SECONDS", 0.01),
        ):
            self.assertTrue(HOST_LOCK.try_lock(lock.fileno()))
            watched = HOST_LOCK.Owner(owner.pid, HOST_LOCK.start_of(owner.pid))
            self.assertTrue(HOST_LOCK.hold_in_background(lock, watched, str(state_dir), ""))
        holder = int(json.loads(self.lock.read_text())["pid"])
        self.addCleanup(os.waitpid, holder, 0)
        self.addCleanup(os.kill, holder, signal.SIGKILL)
        return owner, holder

    def await_text(self, path, text):
        deadline = time.monotonic() + RELEASE_TIMEOUT_SECONDS
        while not (path.exists() and text in path.read_text()):
            self.assertLess(time.monotonic(), deadline, f"{path} never says {text}")
            time.sleep(0.01)

    def test_a_holder_that_fails_logs_it_and_watches_its_owner_on(self):
        owner, holder = self.held_with_failures(1, self.state)
        self.await_text(self.state / "android-host-lock.log", "RuntimeError: unexpected")
        self.assertEqual(self.take(self.lock, "0.2").returncode, 1)
        self.assertTrue(qa.process_running(holder))
        owner.kill()
        self.assertEqual(self.take(self.lock, str(RELEASE_TIMEOUT_SECONDS)).returncode, 0)

    def test_a_holder_whose_failures_differ_logs_each_once_and_only_some(self):
        for messages, logged in ((("one", "two"), 2), (tuple(map(str, range(40))), 20)):
            with self.subTest(messages=len(messages)):
                state = self.root / f"state-{len(messages)}"
                state.mkdir()
                failures = 3 * len(messages)
                owner, _ = self.held_with_failures(failures, state, messages)
                owner.kill()
                self.assertEqual(self.take(self.lock, str(RELEASE_TIMEOUT_SECONDS)).returncode, 0)
                log = (state / "android-host-lock.log").read_text()
                self.assertEqual(log.count("RuntimeError: "), logged)

    def test_a_holder_that_keeps_failing_ends_only_by_a_release_or_without_its_lock_file(self):
        beside = Path(f"{self.lock}.log")
        _, holder = self.held_with_failures(sys.maxsize, self.root / "deleted")
        self.await_text(beside, "RuntimeError: unexpected")
        self.assertEqual(self.take(self.lock, "0.2").returncode, 1)
        self.assertEqual(beside.read_text().count("RuntimeError: "), 1)
        os.kill(holder, signal.SIGTERM)
        self.assertEqual(self.take(self.lock, str(RELEASE_TIMEOUT_SECONDS)).returncode, 0)

        _, holder = self.held_with_failures(sys.maxsize, self.root / "deleted")
        self.lock.unlink()
        deadline = time.monotonic() + RELEASE_TIMEOUT_SECONDS
        while qa.process_running(holder):
            self.assertLess(time.monotonic(), deadline, "the holder runs on")
            time.sleep(0.01)

    def test_a_process_that_reused_the_pid_of_the_owner_is_not_the_owner(self):
        started = HOST_LOCK.start_of(os.getpid())
        self.assertTrue(HOST_LOCK.Owner(os.getpid(), started).alive())
        self.assertFalse(HOST_LOCK.Owner(os.getpid(), "earlier").alive())

    def take(self, path, seconds):
        with path.open("a") as lock:
            command, _ = self.command("lock", str(lock.fileno()), str(path), seconds)
            return run_process(
                command, capture_output=True, text=True, check=False, pass_fds=(lock.fileno(),)
            )

    def test_a_lock_that_stays_held_is_named_with_the_process_that_holds_it(self):
        path = self.root / "pool.lock"
        with path.open("a") as lock:
            holder = qa.start_sleeper(self, pass_fds=(lock.fileno(),))
            fcntl.flock(lock, fcntl.LOCK_EX)
        busy = self.take(path, "0.2")
        self.assertEqual(busy.returncode, 1)
        command = f"{sys.executable} -c "[: HOST_LOCK.COMMAND_LENGTH]
        named = f"is still locked after 0.2 s, by pid {holder.pid} ({command}"
        self.assertIn(named, busy.stderr)
        holder.kill()
        self.assertEqual(self.take(path, str(RELEASE_TIMEOUT_SECONDS)).returncode, 0)

    def test_the_holder_keeps_no_open_file_of_its_caller(self):
        callers = self.root / "caller.lock"
        with callers.open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            acquired = self.acquire(qa.start_sleeper(self).pid, pass_fds=(lock.fileno(),))
        self.assertEqual(acquired.returncode, 0, acquired.stderr)
        self.await_free(callers)
        self.assertEqual(self.release().returncode, 0)

    def test_a_zombie_owner_frees_the_lock(self):
        owner = qa.start_sleeper(self)
        self.assertEqual(self.acquire(owner.pid).returncode, 0)
        os.kill(owner.pid, signal.SIGKILL)
        self.await_free(self.lock)

    def test_a_waiter_ends_with_its_owner(self):
        self.assertEqual(self.acquire(qa.start_sleeper(self).pid).returncode, 0)
        short_lived = start_process(["sleep", "1"])
        self.addCleanup(short_lived.wait)
        waiter = self.acquire(short_lived.pid, wait="60", timeout=RELEASE_TIMEOUT_SECONDS)
        self.assertEqual(waiter.returncode, 1)
        self.assertIn("ended before it got", waiter.stderr)

    def test_release_leaves_a_process_that_reused_the_pid_alone(self):
        stranger = qa.start_sleeper(self)
        with self.lock.open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            holder = {"pid": str(stranger.pid), "started": "1", "state_dir": str(self.state)}
            lock.write(json.dumps(holder))
            lock.flush()
            released = self.release()
        self.assertEqual(released.returncode, 1)
        self.assertIsNone(stranger.poll())


if __name__ == "__main__":
    unittest.main()
