"""Who may end which Android emulator, and when the host lock gets free."""

import concurrent.futures
import fcntl
import json
import os
import re
import shutil
import signal
import time
import unittest
from pathlib import Path

import test_android_host_lock as host_lock
import test_android_qa as qa
import test_android_warm_pool as warm_pool

DEADLINE_SECONDS = 30
IDLE_LONG_AGO = "1.0\n"
UNUSED_PID = "999999999\n"
FOREIGN_AVD = "someone-elses-avd"
SHORT_BOOT = {"BAUKIT_QA_BOOT_TIMEOUT_SECONDS": "0.5"}
REAPED_LATER = {"BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS": "120"}
REAPED_SOON = {"BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS": "1"}


def await_true(test, condition, message):
    deadline = time.monotonic() + DEADLINE_SECONDS
    while not condition():
        test.assertLess(time.monotonic(), deadline, message)
        time.sleep(0.05)


def sleeper(test, *arguments, cwd=None):
    """A process whose command line others can read, which takes a moment after its start."""
    process = qa.start_sleeper(test, *arguments, cwd=cwd)
    command_line = Path(f"/proc/{process.pid}/cmdline")
    await_true(test, command_line.read_bytes, "the process shows no command line")
    return process


def lock_is_free(path):
    with path.open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
    return True


class WarmPoolIdentityTests(unittest.TestCase):
    setUp = warm_pool.AndroidWarmPoolTests.setUp
    executable = warm_pool.AndroidWarmPoolTests.executable
    run_script = warm_pool.AndroidWarmPoolTests.run_script
    prepare_start = warm_pool.AndroidWarmPoolTests.prepare_start
    events_list = warm_pool.AndroidWarmPoolTests.events_list

    def running(self, port=5700):
        return self.pool_state / f"running-emulator-{port}"

    def android(self, action, **overrides):
        result = self.run_script("android-env.sh", action, **overrides)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result

    def test_a_failed_start_on_the_pool_frees_the_lock_at_once(self):
        failed = self.run_script("android-env.sh", "start", FAILURE="snapshot-save")
        self.assertNotEqual(failed.returncode, 0)
        lock = next(self.root.rglob("android-emulators.lock"))
        self.assertTrue(lock_is_free(lock))

    def test_a_pool_emulator_whose_pid_file_cannot_be_written_ends_and_fails_the_boot(self):
        broker = self.scripts / "android-broker.sh"
        full_disk = 'ln -s /dev/full "$warm_pool_dir/slot-$slot.pid"\n  '
        record = 'record_emulator "$warm_pool_dir'
        broker.write_text(broker.read_text().replace(record, full_disk + record))
        start = self.run_script("android-env.sh", "start")
        self.assertNotEqual(start.returncode, 0)
        ended = re.search(r"cannot write \S+, so the emulator process (\d+) ends", start.stderr)
        self.assertIsNotNone(ended, start.stderr)
        self.assertFalse(qa.process_running(int(ended.group(1))))
        self.assertFalse((self.pool_dir / "slot-0.lease").exists())

    def test_an_emulator_without_a_pid_file_ends_only_in_a_slot_of_this_run(self):
        self.android("start")
        self.android("stop", **REAPED_LATER)
        pid_file = self.pool_dir / "slot-0.pid"
        lost = int(pid_file.read_text())
        pid_file.unlink()
        avd = "baukit-pool-1-abc"
        other_slot = sleeper(self, "-avd", avd, cwd=self.pool_dir / "renderer")
        other_pool = sleeper(self, "-avd", "baukit-pool-0-abc", cwd=self.root)
        start = self.android("start")
        self.assertIn(f"ending process {lost}, because it runs baukit-pool-0-", start.stderr)
        self.assertIn(f"process {other_slot.pid} runs {avd} of {self.pool_dir}", start.stderr)
        self.assertFalse(qa.process_running(lost))
        self.assertEqual([other_slot.poll(), other_pool.poll()], [None, None])

    def wait_a_second_for_the_pool_lock(self):
        broker = self.scripts / "android-broker.sh"
        broker.write_text(
            broker.read_text().replace("pool_lock_seconds=60\n", "pool_lock_seconds=1\n")
        )

    def test_a_stop_without_the_pool_lock_keeps_the_leases_for_the_next_stop(self):
        self.wait_a_second_for_the_pool_lock()
        self.android("start")
        with (self.pool_dir / "pool.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            stopped = self.run_script("android-env.sh", "stop")
        self.assertNotEqual(stopped.returncode, 0)
        self.assertIn("pool.lock is still locked after 1 s", stopped.stderr)
        self.assertIn("ownership state was kept", stopped.stderr)
        self.assertTrue((self.pool_dir / "slot-0.lease").exists())
        self.assertIn("released warm pool emulator(s)", self.android("stop").stdout)
        self.assertFalse((self.pool_dir / "slot-0.lease").exists())

    def test_a_claimed_slot_ends_its_idle_reaper_with_the_process_that_sleeps_for_it(self):
        self.android("start")
        self.android("stop", **REAPED_LATER)
        reaper = (self.pool_dir / "slot-0.reaper.pid").read_text().split()[0]
        children = Path(f"/proc/{reaper}/task/{reaper}/children")
        await_true(self, lambda: self.sleeping(children), "the reaper does not sleep")
        sleeping = self.sleeping(children)
        self.android("start")
        await_true(self, lambda: not any(map(qa.process_running, sleeping)), "a sleep runs on")

    def sleeping(self, children):
        return [
            int(pid)
            for pid in children.read_text().split()
            if host_lock.HOST_LOCK.arguments_of(Path("/proc", pid))[-1:] == [b"120"]
        ]

    def test_a_pool_lock_that_another_process_keeps_fails_the_start_with_its_name(self):
        self.wait_a_second_for_the_pool_lock()
        self.pool_dir.mkdir()
        with (self.pool_dir / "pool.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            start = self.run_script("android-env.sh", "start")
        self.assertNotEqual(start.returncode, 0)
        self.assertIn(
            f"{self.pool_dir}/pool.lock is still locked after 1 s, by pid {os.getpid()} (",
            start.stderr,
        )

    def test_a_reused_reaper_pid_gets_no_signal(self):
        self.pool_dir.mkdir()
        for recorded in ("{}\n", "{} 1\n"):
            with self.subTest(recorded=recorded):
                stranger = sleeper(self)
                pid_file = self.pool_dir / "slot-0.reaper.pid"
                pid_file.write_text(recorded.format(stranger.pid))
                self.android("start")
                self.android("stop")
                self.assertIsNone(stranger.poll())

    def test_the_reaper_of_a_claimed_slot_ends(self):
        self.android("start")
        self.android("stop", **REAPED_LATER)
        reaper = int((self.pool_dir / "slot-0.reaper.pid").read_text().split()[0])
        self.assertTrue(qa.process_running(reaper))
        self.android("start")
        await_true(self, lambda: not qa.process_running(reaper), "the reaper runs on")
        self.assertTrue(self.running().exists())

    def test_a_foreign_emulator_on_the_port_of_an_idle_slot_survives(self):
        self.environment.pop("BAUKIT_QA_ANDROID_POOL_BASE_PORT")
        qa.listen_on(self.root / "proc", 5584, 5585)
        self.pool_dir.mkdir()
        (self.pool_dir / "slot-0.port").write_text("5584\n")
        (self.pool_dir / "slot-0.idle").write_text(IDLE_LONG_AGO)
        (self.pool_dir / "slot-0.pid").write_text(UNUSED_PID)
        self.running(5584).write_text(FOREIGN_AVD)
        self.android("boot", **REAPED_LATER)
        self.assertEqual(self.running(5584).read_text(), FOREIGN_AVD)
        self.assertFalse([event for event in self.events_list() if "-s emulator-5584" in event])

    def test_an_emulator_with_the_same_avd_name_on_the_recorded_port_survives(self):
        self.android("start")
        self.android("stop", **REAPED_LATER)
        emulator = int((self.pool_dir / "slot-0.pid").read_text().split()[0])
        name = self.running().read_text()
        (self.pool_dir / "slot-0.port").write_text("5710\n")
        (self.pool_dir / "slot-0.idle").write_text(IDLE_LONG_AGO)
        self.running(5710).write_text(name)
        self.android("boot", **REAPED_SOON)
        self.assertFalse(qa.process_running(emulator))
        self.assertEqual(self.running(5710).read_text(), name)

    def test_a_process_with_the_recorded_pid_but_another_avd_survives(self):
        self.pool_dir.mkdir()
        strangers = [sleeper(self), sleeper(self, "-avd", FOREIGN_AVD, "-port", "5700")]
        for stranger in strangers:
            (self.pool_dir / "slot-0.port").write_text("5700\n")
            (self.pool_dir / "slot-0.idle").write_text(IDLE_LONG_AGO)
            (self.pool_dir / "slot-0.pid").write_text(f"{stranger.pid}\n")
            self.android("boot", **REAPED_LATER)
            self.android("stop")
            self.running().unlink(missing_ok=True)
        self.assertEqual([stranger.poll() for stranger in strangers], [None, None])

    def test_the_idle_reaper_touches_nothing_when_it_cannot_get_the_host_lock(self):
        script = self.scripts / "android-host-lock.py"
        original = script.read_text()
        refused = self.root / "refused"
        self.android("start")
        script.write_text(
            "import pathlib, sys\n"
            "if sys.argv[1] == 'acquire':\n"
            f"    pathlib.Path({str(refused)!r}).touch()\n"
            "    sys.exit(1)\n" + original
        )
        self.android("stop", **REAPED_SOON)
        await_true(self, refused.exists, "the reaper never asked for the host lock")
        reaper = int((self.pool_dir / "slot-0.reaper.pid").read_text().split()[0])
        await_true(self, lambda: not qa.process_running(reaper), "the reaper goes on")
        self.assertTrue(self.running().exists())

    def test_a_stale_lease_list_does_not_touch_the_slot_of_another_project(self):
        project_a = {"BAUKIT_QA_STATE_DIR": str(self.root / "project-a/.qa")}
        project_b = {"BAUKIT_QA_STATE_DIR": str(self.root / "project-b/.qa")}
        self.android("start", **project_a)
        leases = self.root / "project-a/.qa/android-pool-leases"
        stale = leases.read_text()
        self.android("stop", **project_a)
        self.android("start", **project_b)
        leases.write_text(stale)
        lease = (self.pool_dir / "slot-0.lease").read_text()
        self.events.unlink()
        self.android("stop", **project_a)
        self.assertFalse([event for event in self.events_list() if "-s emulator-5700" in event])
        self.assertEqual((self.pool_dir / "slot-0.lease").read_text(), lease)
        self.assertTrue(self.running().exists())

    def test_a_snapshot_that_hangs_is_replaced_at_once_and_named(self):
        launched = 'printf \'%s\' "$avd" > "$running"\n'
        hang = (
            '[[ -z "$snapshot" || ! -e "$POOL_STATE/broken" ]] || '
            'touch "$POOL_STATE/not-booted-emulator-$port"\n'
        )
        self.assertIn(launched, warm_pool.WARM_POOL_EMULATOR)
        self.executable(
            self.sdk / "emulator/emulator",
            warm_pool.WARM_POOL_EMULATOR.replace(launched, launched + hang),
        )
        self.android("start")
        self.android("stop")
        self.running().unlink()
        await_true(
            self,
            lambda: not qa.process_running(int((self.pool_dir / "slot-0.pid").read_text())),
            "the fake emulator runs on",
        )
        (self.pool_state / "broken").touch()
        self.events.unlink()
        repaired = self.android("start", **SHORT_BOOT)
        self.assertIn(
            "emulator-5700 did not get ready from snapshot baukit-clean-", repaired.stderr
        )
        launches = [event for event in self.events_list() if event.startswith("emulator ")]
        self.assertEqual([event.endswith("snapshot=") for event in launches], [False, True])


class HostLockOutlivesItsOwnerTests(unittest.TestCase):
    setUp = host_lock.AndroidHostLockTests.setUp
    executable = host_lock.AndroidHostLockTests.executable
    run_script = host_lock.AndroidHostLockTests.run_script
    prepare_start = host_lock.AndroidHostLockTests.prepare_start
    stop_owner = host_lock.AndroidHostLockTests.stop_owner
    android = host_lock.AndroidHostLockTests.android

    @property
    def lock(self):
        return self.root / "xdg-cache/baukit/android-emulators.lock"

    def emulator(self, project="project-a"):
        return int((self.root / project / "android-emulator-5556.pid").read_text())

    def boot(self):
        boot = self.android("project-a", "boot")
        self.assertEqual(boot.returncode, 0, boot.stderr)

    def test_a_killed_owner_frees_the_lock_after_its_emulators_stopped(self):
        self.boot()
        emulator = self.emulator()
        stopping = self.root / "stopping"
        finish = self.root / "finish"
        self.block_stop(stopping, finish)
        self.stop_owner()
        await_true(self, stopping.exists, "nobody stopped the emulators")
        self.assertFalse(lock_is_free(self.lock))
        self.assertTrue(qa.process_running(emulator))
        finish.touch()
        await_true(self, lambda: lock_is_free(self.lock), "the lock stays held")
        self.assertFalse(qa.process_running(emulator))

    def block_stop(self, stopping, finish):
        script = self.scripts / "android-env.sh"
        original = script.with_name("android-env.original.sh")
        script.rename(original)
        script.write_text(
            f'touch "{stopping}"\nwhile [ ! -e "{finish}" ]'
            ' && kill -0 "$TEST_RUNNER_PID"; do sleep 0.05; done\n'
            f'mv "{original}" "$0"\nexec bash "$0" "$@"\n'
        )

    def test_a_stop_that_keeps_failing_keeps_the_lock_and_names_the_way_out(self):
        self.boot()
        services = self.scripts / "services.sh"
        original = services.read_text()
        services.write_text("exit 3\n")
        self.stop_owner()
        await_true(
            self, lambda: "command" in json.loads(self.lock.read_text()), "no command is named"
        )
        holder = json.loads(self.lock.read_text())
        self.owner = qa.start_sleeper(self)
        blocked = self.android("project-b", "boot")
        self.assertEqual(blocked.returncode, 1)
        for part in (str(self.root / "project-a"), f"pid {holder['pid']}", "make qa-android-down"):
            self.assertIn(part, blocked.stderr)
        services.write_text(original)
        self.assertEqual(self.android("project-a", "stop").returncode, 0)
        self.assertTrue(lock_is_free(self.lock))

    def test_a_holder_that_cannot_stop_ends_once_its_lock_file_is_gone(self):
        self.boot()
        (self.scripts / "services.sh").write_text("exit 3\n")
        self.stop_owner()
        await_true(
            self, lambda: "command" in json.loads(self.lock.read_text()), "no command is named"
        )
        holder = int(json.loads(self.lock.read_text())["pid"])
        self.lock.unlink()
        await_true(self, lambda: not qa.process_running(holder), "the holder runs on")

    def emulator_in(self, state_dir):
        renderer = state_dir / "renderer"
        renderer.mkdir(parents=True, exist_ok=True)
        return sleeper(self, "-avd", "project-avd", "-port", "5556", cwd=renderer)

    def test_a_deleted_project_ends_its_emulators_while_the_owner_lives(self):
        self.boot()
        project = self.root / "project-a"
        ours, other = self.emulator_in(project), self.emulator_in(self.root / "project-ab")
        no_emulator = sleeper(self, cwd=project / "renderer")
        shutil.rmtree(self.scripts)
        shutil.rmtree(project)
        shutil.rmtree(self.root / "project-ab")
        recreated = self.emulator_in(project)
        await_true(self, lambda: lock_is_free(self.lock), "the lock stays held")
        self.assertFalse(qa.process_running(ours.pid))
        self.assertIsNone(self.owner.poll())
        for process in (other, no_emulator, recreated):
            self.assertTrue(qa.process_running(process.pid))

    def test_a_deleted_project_ends_its_emulators_without_its_lock_file_too(self):
        self.boot()
        emulator = self.emulator_in(self.root / "project-a")
        self.lock.unlink()
        shutil.rmtree(self.root / "project-a")
        self.assertEqual(emulator.wait(host_lock.RELEASE_TIMEOUT_SECONDS), -signal.SIGTERM)

    def test_a_deleted_state_directory_alone_ends_the_emulators_too(self):
        self.boot()
        emulator = self.emulator_in(self.root / "project-a")
        shutil.rmtree(self.root / "project-a")
        await_true(self, lambda: lock_is_free(self.lock), "the lock stays held")
        self.assertFalse(qa.process_running(emulator.pid))

    def test_a_moved_project_keeps_its_emulators_until_the_owner_ends(self):
        self.boot()
        project = self.root / "project-a"
        emulator = self.emulator_in(project)
        self.scripts.rename(self.scripts.with_name("gone"))
        project.rename(self.root / "moved")
        time.sleep(2 * host_lock.HOST_LOCK.POLL_SECONDS)
        self.assertFalse(lock_is_free(self.lock))
        self.assertTrue(qa.process_running(emulator.pid))
        self.stop_owner()
        await_true(self, lambda: lock_is_free(self.lock), "the lock stays held")
        self.assertFalse(qa.process_running(emulator.pid))

    def test_the_way_out_of_a_deleted_project_names_no_script(self):
        state, scripts = self.root / "state", self.root / "scripts"
        scripts.mkdir()
        project = host_lock.HOST_LOCK.Project(
            host_lock.HOST_LOCK.StateDirectory(str(state)), str(state), str(scripts)
        )
        self.addCleanup(os.close, project.state.descriptor)
        emulator = self.emulator_in(state)
        self.assertEqual(project.manual_stop("the.lock"), "make qa-android-down")
        scripts.rmdir()
        self.assertEqual(project.manual_stop("the.lock"), f"kill -KILL {emulator.pid}")
        emulator.kill()
        emulator.wait()
        self.assertEqual(project.manual_stop("the.lock"), "end its emulators, then rm the.lock")

    def test_an_emulator_whose_pid_file_cannot_be_written_ends_and_fails_the_boot(self):
        (self.root / "project-a/android-emulator-5556.pid").mkdir(parents=True)
        boot = self.android("project-a", "boot")
        self.assertNotEqual(boot.returncode, 0)
        ended = re.search(r"cannot write \S+, so the emulator process (\d+) ends", boot.stderr)
        self.assertIsNotNone(ended, boot.stderr)
        self.assertFalse(qa.process_running(int(ended.group(1))))
        self.assertTrue(lock_is_free(self.lock))

    def test_the_stop_of_the_lock_holder_leaves_the_lock_to_it(self):
        self.boot()
        stopped = self.android("project-a", "stop", BAUKIT_GATE_ANDROID_HOST_LOCK="held")
        self.assertEqual(stopped.returncode, 0, stopped.stderr)
        self.assertFalse(lock_is_free(self.lock))
        self.assertEqual(self.android("project-a", "stop").returncode, 0)
        self.assertTrue(lock_is_free(self.lock))

    def test_stops_at_the_same_time_and_one_after_them_all_succeed(self):
        self.boot()
        self.events.unlink()
        emulator = self.emulator()
        with concurrent.futures.ThreadPoolExecutor() as executor:
            stops = [executor.submit(self.android, "project-a", "stop") for _ in range(3)]
        for stop in (*(future.result() for future in stops), self.android("project-a", "stop")):
            self.assertEqual(stop.returncode, 0, stop.stderr)
        self.assertFalse(qa.process_running(emulator))
        self.assertEqual(self.events.read_text().count("emulator-5556 emu kill"), 1)
        self.assertTrue(lock_is_free(self.lock))

    def test_a_failed_start_frees_the_lock_at_once(self):
        failed = self.android("project-a", "start", FAILURE="install")
        self.assertNotEqual(failed.returncode, 0)
        self.assertTrue(lock_is_free(self.lock))

    def test_a_stop_ends_an_emulator_that_adb_cannot_reach(self):
        self.boot()
        emulator = self.emulator()
        self.attached.unlink(missing_ok=True)
        stop = self.android("project-a", "stop", FAILURE="kill")
        self.assertEqual(stop.returncode, 0, stop.stderr)
        self.assertFalse(qa.process_running(emulator))


if __name__ == "__main__":
    unittest.main()
