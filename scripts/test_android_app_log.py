import shutil
import sys
import tempfile
import unittest
from pathlib import Path

import test_android_qa as qa
from process_runner import run_process

SCRIPT = qa.TEMPLATES / "scripts/qa/android-app-log.py"
LOGS = Path(__file__).resolve().parent / "fixtures/logcat"
APP_ID = "dev.baukit.test"
RUNNING_APP_LOG = "01-01 10:00:03.500  4200  4230 E ReactNativeJS: TypeError\n"


def check(log, *pids):
    return run_process(
        [sys.executable, str(SCRIPT), str(log), APP_ID, *pids],
        capture_output=True,
        text=True,
        check=False,
    )


class AppLogTests(unittest.TestCase):
    def temporary_log(self, text):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        log = Path(directory.name) / "logcat.txt"
        log.write_text(text)
        return log

    def test_a_crash_of_the_app_fails(self):
        result = check(LOGS / "crash.txt")
        self.assertEqual(result.returncode, 1)
        self.assertIn("FATAL EXCEPTION: main", result.stderr)

    def test_a_javascript_error_of_the_app_fails(self):
        result = check(LOGS / "js-error.txt")
        self.assertEqual(result.returncode, 1)
        self.assertIn("TypeError: undefined is not a function", result.stderr)

    def test_errors_of_other_processes_pass(self):
        result = check(LOGS / "clean.txt")
        self.assertEqual((result.returncode, result.stderr), (0, ""))

    def test_an_app_that_ran_before_the_log_started_is_checked(self):
        result = check(self.temporary_log(RUNNING_APP_LOG), "4200")
        self.assertEqual(result.returncode, 1)
        self.assertIn("TypeError", result.stderr)

    def check_apksim(self, text):
        return run_process(
            [sys.executable, str(SCRIPT), "--apksim", str(self.temporary_log(text)), APP_ID],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_an_error_in_the_log_of_apksim_fails(self):
        started = "I/ReactNativeJS: Running app\n"
        for error in ("E/ReactNativeJS: TypeError", "E/AndroidRuntime: FATAL EXCEPTION: main"):
            with self.subTest(error):
                result = self.check_apksim(f"{started}{error}\n")
                self.assertEqual(result.returncode, 1)
                self.assertIn(error, result.stderr)

    def test_a_log_of_apksim_passes_without_an_error_and_fails_without_the_app(self):
        clean = "--------- apksim 1\nI/ReactNativeJS: Running app\nE/OpenGLRenderer: slow\n"
        self.assertEqual(self.check_apksim(clean).returncode, 0)
        result = self.check_apksim("--------- apksim 1\n")
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"shows no process of {APP_ID}", result.stderr)

    def test_a_log_that_proves_nothing_fails(self):
        empty = self.temporary_log("\n")
        for log, message in (
            (empty.with_name("missing.txt"), "cannot read the device log"),
            (empty, "is empty"),
            (self.temporary_log(RUNNING_APP_LOG), f"shows no process of {APP_ID}"),
        ):
            with self.subTest(message=message):
                result = check(log)
                self.assertEqual(result.returncode, 1)
                self.assertIn(message, result.stderr)


class MaestroRunLogTests(unittest.TestCase):
    setUp = qa.AndroidQaTests.setUp
    executable = qa.AndroidQaTests.executable
    owned = qa.AndroidQaTests.owned
    run_script = qa.AndroidQaTests.run_script
    flow_tree = qa.AndroidQaTests.flow_tree

    def run_with_log(self, log, maestro_status=0):
        self.owned()
        self.flow_tree({".maestro/smoke.yaml": "appId: test\n---\n- launchApp\n"})
        self.executable(self.tools / "maestro", f"exit {maestro_status}\n")
        shutil.copy(log, self.root / "device-log")
        return self.run_script(
            "run-maestro.sh", "android", DEVICE_LOG=str(self.root / "device-log")
        )

    def kept_log(self):
        return self.mobile / "maestro-debug/logcat-emulator-5556.txt"

    def test_passed_flows_fail_the_run_when_the_app_logged_errors(self):
        for name in ("crash.txt", "js-error.txt"):
            with self.subTest(name=name):
                self.setUp()
                result = self.run_with_log(LOGS / name)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn(f"{APP_ID} logged 1 errors", result.stderr)
                self.assertEqual(self.kept_log().read_text(), (LOGS / name).read_text())

    def test_a_clean_log_passes_and_is_dropped(self):
        result = self.run_with_log(LOGS / "clean.txt")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse(self.kept_log().exists())

    def test_an_empty_log_fails_the_run(self):
        result = self.run_with_log("/dev/null")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("is empty", result.stderr)

    def test_a_failed_flow_keeps_its_own_status(self):
        result = self.run_with_log(LOGS / "crash.txt", maestro_status=7)
        self.assertEqual(result.returncode, 7, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
