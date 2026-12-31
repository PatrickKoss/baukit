from __future__ import annotations

import json
import shutil
import signal
import subprocess
import sys
import time
import unittest

import test_android_qa as qa
from process_runner import run_process, start_process
from test_android_engine_apksim import FAKE_DOCKER

QA = qa.TEMPLATES / "scripts/qa"
WATCHDOG_SECONDS = 60
QUIET_DOCKER = FAKE_DOCKER.replace("E/ReactNativeJS: noise", "I/ReactNativeJS: noise")
PLAIN = ".maestro/plain.yaml"
TAGGED = ".maestro/sign-in.yaml"
FLOW = "appId: test\n---\n- launchApp\n"
GOOGLE_ONLY = "appId: test\ntags:\n  - google-only # needs a browser\n---\n- launchApp\n"
MAESTRO = """
echo "maestro $*" >>"$EVENTS"
[[ "${MAESTRO_HANGS:-}" == "" ]] || { touch "$MAESTRO_HANGS"; exec sleep 600; }
exit "${MAESTRO_STATUS:-0}"
"""
WAIT_FOR_THE_OTHER_ENGINE = """
touch "$EVENTS.{own}"
for _ in $(seq 600); do [[ ! -e "$EVENTS.{other}" ]] || break; sleep 0.05; done
[[ -e "$EVENTS.{other}" ]] || exit 9
"""


class AndroidSplitTests(unittest.TestCase):
    executable = qa.AndroidQaTests.executable
    owned = qa.AndroidQaTests.owned
    prepare_start = qa.AndroidQaTests.prepare_start
    flow_tree = qa.AndroidQaTests.flow_tree

    def setUp(self):
        qa.AndroidQaTests.setUp(self)
        for name in (
            "android-apksim-flow.sh",
            "android-apksim-image.sh",
            "android-apksim-relay.py",
            "android-apksim-wifi.sh",
            "android-engine-apksim.sh",
            "apksim.Dockerfile",
            "install-maestro.sh",
            "run-maestro-split.sh",
        ):
            (self.scripts / name).write_text(qa.render((QA / name).read_text(), True))
        shutil.copyfile(qa.TEMPLATES / "Makefile", self.mobile / "Makefile")
        (self.scripts / "android-sdk.sh").write_text("exit 0\n")
        (self.mobile / "package.json").write_text("{}")
        self.prepare_start()
        emulator = self.sdk / "emulator/emulator"
        attach = emulator.read_text().replace("\n", '\ntouch "$ATTACHED"\n', 1)
        emulator.write_text(attach)
        self.world = self.root / "docker"
        (self.world / "containers").mkdir(parents=True)
        self.docker = self.root / "docker.py"
        self.docker.write_text(QUIET_DOCKER)
        self.executable(self.tools / "docker", f'exec "{sys.executable}" "{self.docker}" "$@"\n')
        self.executable(self.tools / "maestro", MAESTRO)
        self.environment |= {
            "DOCKER_WORLD": str(self.world),
            "BAUKIT_QA_ANDROID_PORT": "5556",
            "BAUKIT_QA_HEADLESS": "1",
        }
        self.flow_tree({PLAIN: FLOW, TAGGED: GOOGLE_ONLY})

    def make(self, target="e2e-android", engine="apksim", **environment):
        return run_process(
            ["make", "-C", str(self.mobile), target, f"ANDROID_ENGINE={engine}"],
            env=self.environment | environment,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=WATCHDOG_SECONDS,
            check=False,
        )

    def google_flows(self):
        lines = self.events.read_text().splitlines() if self.events.exists() else []
        return [line.split()[-1] for line in lines if line.startswith("maestro ")]

    def apksim_flows(self):
        calls = self.world / "calls"
        lines = map(json.loads, calls.read_text().splitlines()) if calls.exists() else ()
        return [call[call.index("run") + 1] for call in lines if "/qa/flow.sh" in call[:-2]]

    def summary(self, result):
        lines = result.stdout.splitlines()
        start = lines.index("qa: summary of both Android engines")
        return [line for line in lines[start + 1 :] if line.startswith("qa: ") and " on " in line]

    def assert_nothing_runs(self):
        self.assertEqual(list((self.world / "containers").iterdir()), [])
        self.assertFalse((self.state / "android-owned").exists())
        self.assertEqual(list(self.state.glob("split.*")), [])

    def test_one_command_runs_each_flow_on_the_engine_that_can_run_it(self):
        reports = self.root / "reports"
        result = self.make(BAUKIT_GATE_TEST_REPORT_DIR=str(reports))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual((self.apksim_flows(), self.google_flows()), ([PLAIN], [TAGGED]))
        expected = [f"qa: {PLAIN} on apksim: passed", f"qa: {TAGGED} on google: passed"]
        self.assertEqual(self.summary(result), expected)
        self.assertNotIn("leaves out", result.stderr + result.stdout)
        for folder in (reports, self.mobile / "maestro-debug"):
            self.assertEqual(
                (folder / "maestro-summary.txt").read_text().splitlines()[1:], expected
            )
            engines = (folder / "android-engine.txt").read_text().splitlines()
            self.assertEqual([line.split()[3] for line in engines], ["apksim", "google"])
        self.assert_nothing_runs()

    def test_a_failed_flow_on_either_engine_fails_the_command_and_is_named(self):
        cases = {
            "apksim": ({"DOCKER_FAILURE": "wrong-text"}, 1, PLAIN, TAGGED),
            "google": ({"MAESTRO_STATUS": "3"}, 3, TAGGED, PLAIN),
        }
        for engine, (environment, status, failed, passed) in cases.items():
            with self.subTest(engine):
                self.make("qa-android")
                result = self.make("e2e-android-live", **environment)
                self.assertNotEqual(result.returncode, 0)
                summary = self.summary(result)
                self.assertIn(f"qa: {failed} on {engine}: failed with exit {status}", summary)
                other = {"apksim": "google", "google": "apksim"}[engine]
                self.assertIn(f"qa: {passed} on {other}: passed", summary)

    def test_a_missing_image_fails_with_its_reason_and_never_runs_on_google(self):
        result = self.make(DOCKER_FAILURE="no-image")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("android-apksim-image.sh build", result.stderr)
        self.assertEqual((self.apksim_flows(), self.google_flows()), ([], []))
        self.assertNotIn("adb ", self.events.read_text())

    def test_the_engines_run_side_by_side_on_a_host_with_spare_capacity(self):
        wait = WAIT_FOR_THE_OTHER_ENGINE.format(own="google", other="apksim")
        self.executable(self.tools / "maestro", wait)
        wait = WAIT_FOR_THE_OTHER_ENGINE.format(own="apksim", other="google")
        self.executable(
            self.tools / "docker",
            f'if [[ "$*" == *"flow.sh run"* ]]; then {wait} fi\n'
            f'exec "{sys.executable}" "{self.docker}" "$@"\n',
        )
        result = self.make()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("side by side", result.stdout)

    def test_google_starts_after_apksim_on_a_host_without_spare_memory(self):
        (self.root / "proc/meminfo").write_text("MemTotal: 1000 kB\nMemAvailable: 100 kB\n")
        self.executable(self.tools / "maestro", '[[ -s "$DOCKER_WORLD/calls" ]]\n' + MAESTRO)
        result = self.make()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(
            "no spare capacity (MemAvailable 10%), so google starts after apksim", result.stdout
        )
        lines = result.stdout.splitlines()
        last_of_apksim = max(i for i, line in enumerate(lines) if line.startswith("[apksim]"))
        first_of_google = min(i for i, line in enumerate(lines) if line.startswith("[google]"))
        self.assertLess(last_of_apksim, first_of_google)

    def test_an_emulator_that_does_not_start_fails_the_command_and_names_its_flows(self):
        self.executable(self.sdk / "emulator/emulator", "exit 1\n")
        result = self.make()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(
            self.summary(result),
            [f"qa: {PLAIN} on apksim: passed", f"qa: {TAGGED} on google: did not run"],
        )

    def test_a_crash_after_the_flows_fails_the_command_and_names_the_engine(self):
        log = self.root / "device-log"
        log.write_text(
            "01-01 10:00:00.000 690 730 I ActivityManager: Start proc 1:dev.baukit.test/u0a1\n"
            "01-01 10:00:01.000 1 1 E ReactNativeJS: broken\n"
        )
        result = self.make(DEVICE_LOG=str(log))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("qa: every flow on google passed, but its run failed", result.stdout)

    def test_without_an_untagged_flow_only_google_runs(self):
        (self.mobile / PLAIN).unlink()
        result = self.make()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.summary(result), [f"qa: {TAGGED} on google: passed"])
        self.assertEqual(self.apksim_flows(), [])

    def test_google_runs_every_flow_itself_when_it_is_the_engine(self):
        result = self.make(engine="google")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(sorted(self.google_flows()), [PLAIN, TAGGED])
        self.assertNotIn("summary of both", result.stdout)
        self.assertEqual(list((self.world / "containers").iterdir()), [])

    def test_the_flows_of_the_hook_are_split_and_each_engine_gets_its_own_shard(self):
        self.flow_tree({".maestro/more/extra.yaml": GOOGLE_ONLY})
        (self.scripts / "local.sh").write_text(
            "qa_maestro_left_out=(.maestro/sign-in.yaml)\n"
            "qa_maestro_flows() { echo .maestro/plain.yaml; echo .maestro/more/extra.yaml; }\n"
        )
        result = self.make()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.apksim_flows(), [PLAIN])
        self.assertEqual(self.google_flows(), [".maestro/more/extra.yaml"])
        self.assertIn("BAUKIT_QA_SHARD_INDEX=0", (self.world / "calls").read_text())
        self.assertIn("BAUKIT_QA_SHARD_INDEX=1", self.events.read_text())

    def test_declared_shards_are_refused_with_the_setting_to_use(self):
        (self.scripts / "local.sh").write_text(f"qa_maestro_shards=({TAGGED})\n")
        result = self.make()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("name the flows in qa_maestro_flows", result.stderr)
        self.assertEqual(self.google_flows(), [])

    def test_a_signal_stops_the_flows_of_both_engines(self):
        self.assertEqual(self.make("qa-android").returncode, 0)
        hangs = self.root / "maestro-hangs"
        process = start_process(
            ["bash", str(self.scripts / "run-maestro.sh"), "android"],
            env=self.environment
            | {
                "BAUKIT_QA_ANDROID_ENGINE": "apksim",
                "DOCKER_FAILURE": "flow-hangs",
                "MAESTRO_HANGS": str(hangs),
            },
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        self.addCleanup(process.kill)
        deadline = time.monotonic() + WATCHDOG_SECONDS
        while not (hangs.exists() and (self.world / "hangs").exists()):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.02)
        process.send_signal(signal.SIGTERM)
        output, _ = process.communicate(timeout=WATCHDOG_SECONDS)
        self.assertEqual(process.returncode, 128 + signal.SIGTERM, output)
        self.assertTrue((self.world / "stopped").exists(), output)
        self.assertEqual(list(self.state.glob("split.*")), [])
        self.assertEqual(self.make("qa-android-down").returncode, 0)
        self.assert_nothing_runs()


if __name__ == "__main__":
    unittest.main()
