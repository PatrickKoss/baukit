"""Who may end which Android emulator, and when the host lock gets free."""

import concurrent.futures
import fcntl
import json
import shutil
import sys
import time
import unittest

import test_android_host_lock as host_lock
import test_android_qa as qa
import test_android_warm_pool as warm_pool
from process_runner import start_process

DEADLINE_SECONDS = 30
IDLE_LONG_AGO = "1.0\n"
UNUSED_PID = "999999999\n"
FOREIGN_AVD = "someone-elses-avd"
SHORT_BOOT = {"BAUKIT_QA_BOOT_TIMEOUT_SECONDS": "0.5"}
REAPED_SOON = {"BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS": "1"}


def await_true(test, condition, message):
    deadline = time.monotonic() + DEADLINE_SECONDS
    while not condition():
        test.assertLess(time.monotonic(), deadline, message)
        time.sleep(0.05)


def sleeper(test, *arguments, cwd=None):
    process = start_process(
        ["sh", "-c", "while :; do sleep 0.2; done", "sleeper", *arguments], cwd=cwd
    )
    test.addCleanup(process.wait)
    test.addCleanup(process.kill)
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
        self.android("stop", BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS="600")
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
        self.android("boot", BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS="600")
        self.assertEqual(self.running(5584).read_text(), FOREIGN_AVD)
        self.assertFalse([event for event in self.events_list() if "-s emulator-5584" in event])

    def test_an_emulator_with_the_same_avd_name_on_the_recorded_port_survives(self):
        self.android("start")
        self.android("stop", BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS="600")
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
            self.android("boot", BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS="600")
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
            f'touch "{stopping}"\nwhile [ ! -e "{finish}" ]; do sleep 0.05; done\n'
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
        self.owner = start_process([sys.executable, "-c", "import time; time.sleep(600)"])
        blocked = self.android("project-b", "boot")
        self.assertEqual(blocked.returncode, 1)
        for part in (str(self.root / "project-a"), f"pid {holder['pid']}", "make qa-android-down"):
            self.assertIn(part, blocked.stderr)
        services.write_text(original)
        self.assertEqual(self.android("project-a", "stop").returncode, 0)
        self.assertTrue(lock_is_free(self.lock))

    def test_a_holder_that_cannot_stop_ends_once_its_lock_file_is_gone(self):
        self.boot()
        emulator = self.emulator()
        self.scripts.rename(self.scripts.with_name("gone"))
        self.stop_owner()
        await_true(
            self, lambda: "command" in json.loads(self.lock.read_text()), "no command is named"
        )
        holder = int(json.loads(self.lock.read_text())["pid"])
        self.assertTrue(qa.process_running(emulator))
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

    def test_a_deleted_state_directory_alone_ends_the_emulators_too(self):
        self.boot()
        emulator = self.emulator_in(self.root / "project-a")
        shutil.rmtree(self.root / "project-a")
        await_true(self, lambda: lock_is_free(self.lock), "the lock stays held")
        self.assertFalse(qa.process_running(emulator.pid))

    def test_a_moved_state_directory_keeps_the_lock_and_the_emulators(self):
        self.boot()
        project = self.root / "project-a"
        emulator = self.emulator_in(project)
        self.scripts.rename(self.scripts.with_name("gone"))
        project.rename(self.root / "moved")
        self.stop_owner()
        await_true(
            self, lambda: "command" in json.loads(self.lock.read_text()), "no command is named"
        )
        self.assertFalse(lock_is_free(self.lock))
        self.assertTrue(qa.process_running(emulator.pid))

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
