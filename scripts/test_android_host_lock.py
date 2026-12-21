import os
import signal
import sys
import time
import unittest

import test_android_qa as qa
from process_runner import start_process

RELEASE_TIMEOUT_SECONDS = 10


class AndroidHostLockTests(unittest.TestCase):
    def setUp(self):
        qa.AndroidQaTests.setUp(self)
        self.prepare_start()
        self.owner = start_process([sys.executable, "-c", "import time; time.sleep(600)"])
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
        self.assertIn(f"the Android emulators of {self.root / holder} still hold", boot.stderr)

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
        self.owner = start_process([sys.executable, "-c", "import time; time.sleep(600)"])
        self.assert_boots("project-b")

    def test_a_failed_boot_frees_the_lock(self):
        failed = self.android("project-a", "start", FAILURE="install")
        self.assertNotEqual(failed.returncode, 0)
        self.attached.unlink(missing_ok=True)
        boot = self.android("project-b", "boot")
        self.assertEqual(boot.returncode, 0, boot.stderr)


if __name__ == "__main__":
    unittest.main()
