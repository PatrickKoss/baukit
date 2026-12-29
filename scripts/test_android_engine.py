from __future__ import annotations

import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

import test_android_qa as qa
from process_runner import run_process
from test_android_qa import CALLER_SETTING_PREFIXES, CALLER_SETTINGS

REPOSITORY = Path(__file__).resolve().parents[1]
TEMPLATES = REPOSITORY / "templates"
MOBILE = TEMPLATES / "mobile/mobile"
ENGINE_VERSION = "99.1"
FAKE_ENGINE = """\
echo "{name} $*" >>"$ENGINE_CALLS"
[[ "$1" != version ]] || echo {version}
[[ "$1" != serial ]] || echo {name}-device
[[ "$1" != "${{ENGINE_FAILURE:-}}" ]] || exit 7
"""


class AndroidEngineCase(unittest.TestCase):
    engines = ("google", "apksim")

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.scripts = self.root / "mobile/scripts/qa"
        self.scripts.mkdir(parents=True)
        shutil.copyfile(MOBILE / "scripts/qa/android.sh", self.scripts / "android.sh")
        for name in self.engines:
            (self.scripts / f"android-engine-{name}.sh").write_text(
                FAKE_ENGINE.format(name=name, version=ENGINE_VERSION)
            )
        self.calls_file = self.root / "calls"
        self.environment = {
            name: value
            for name, value in os.environ.items()
            if not name.startswith(CALLER_SETTING_PREFIXES)
            and name not in {*CALLER_SETTINGS, "ANDROID_ENGINE", "MAKEFLAGS", "MAKELEVEL"}
        } | {"ENGINE_CALLS": str(self.calls_file)}

    def calls(self) -> list[str]:
        if not self.calls_file.exists():
            return []
        found = self.calls_file.read_text().splitlines()
        self.calls_file.unlink()
        return found

    def setting(self, value: str) -> None:
        (self.root / "baukit.toml").write_text(f'[quality]\nandroid_engine = "{value}"\n')

    def android(self, *arguments: str, **environment: str) -> subprocess.CompletedProcess[str]:
        return run_process(
            ["bash", str(self.scripts / "android.sh"), *arguments],
            env=self.environment | environment,
            capture_output=True,
            text=True,
            check=False,
        )

    def make(self, folder: Path, *arguments: str, **environment: str):
        return run_process(
            ["make", "-C", str(folder), "--no-print-directory", *arguments],
            env=self.environment | environment,
            capture_output=True,
            text=True,
            check=False,
        )


class AndroidEngineChoiceTests(AndroidEngineCase):
    def setUp(self):
        super().setUp()
        (self.scripts / "android-sdk.sh").write_text('echo sdk >>"$ENGINE_CALLS"\n')
        (self.scripts / "run-maestro.sh").write_text('echo "maestro $1" >>"$ENGINE_CALLS"\n')
        (self.root / "mobile/Makefile").write_text((MOBILE / "Makefile").read_text())
        backend = (TEMPLATES / "backend/Makefile").read_text()
        targets = backend[backend.index("ifeq ($(origin ANDROID_ENGINE)") :]
        targets = targets[: targets.index("{% endif %}")]
        targets = f"qa-android-setup:\n\tbash mobile/scripts/qa/android-sdk.sh\n\n{targets}"
        (self.root / "Makefile").write_text(targets)

    def test_the_command_line_wins_over_the_environment_the_setting_and_the_default(self):
        for folder in (self.root, self.root / "mobile"):
            with self.subTest(folder=folder.name):
                (self.root / "baukit.toml").unlink(missing_ok=True)
                self.assertIn("google", self.started_by_make(folder))
                self.setting("apksim")
                self.assertIn("apksim", self.started_by_make(folder))
                environment = {"BAUKIT_QA_ANDROID_ENGINE": "google"}
                self.assertIn("google", self.started_by_make(folder, **environment))
                self.assertIn(
                    "apksim", self.started_by_make(folder, "ANDROID_ENGINE=apksim", **environment)
                )

    def started_by_make(self, folder: Path, *arguments: str, **environment: str) -> str:
        self.calls()
        result = self.make(folder, "qa-android", *arguments, **environment)
        self.assertEqual(result.returncode, 0, result.stderr)
        (started,) = (call for call in self.calls() if call.endswith(" start"))
        lines = [line for line in result.stdout.splitlines() if not line.startswith("bash ")]
        expected = f"qa: Android engine {started.split()[0]} {ENGINE_VERSION}"
        self.assertEqual({lines[0], lines[-1]}, {expected})
        return started

    def test_an_empty_variable_leaves_the_choice_to_the_setting(self):
        self.setting("apksim")
        result = self.android("engine", BAUKIT_QA_ANDROID_ENGINE="")
        self.assertEqual((result.returncode, result.stdout), (0, "apksim\n"))

    def test_another_settings_file_can_hold_the_setting(self):
        settings = self.root / "gate.toml"
        settings.write_text('[quality]\nandroid_engine = "apksim"\n')
        self.assertEqual(self.android("engine", str(settings)).stdout, "apksim\n")

    def test_an_unknown_engine_fails_before_anything_starts(self):
        for source in ("setting", "environment", "command line"):
            for target in ("qa-android", "e2e-android", "e2e-mobile", "e2e-android-live"):
                with self.subTest(source=source, target=target):
                    (self.root / "baukit.toml").unlink(missing_ok=True)
                    arguments, environment = [], {}
                    if source == "setting":
                        self.setting("gogle")
                    elif source == "environment":
                        environment["BAUKIT_QA_ANDROID_ENGINE"] = "gogle"
                    else:
                        arguments.append("ANDROID_ENGINE=gogle")
                    result = self.make(self.root / "mobile", target, *arguments, **environment)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("unknown Android engine 'gogle'", result.stderr)
                    self.assertIn("google apksim", result.stderr)
                    self.assertEqual(self.calls(), [])

    def test_a_known_engine_without_its_script_says_so(self):
        (self.scripts / "android-engine-apksim.sh").unlink()
        for action in ("start", "boot", "install", "serial", "version"):
            result = self.android(action, BAUKIT_QA_ANDROID_ENGINE="apksim")
            self.assertEqual(result.returncode, 2)
            self.assertIn("engine apksim is not built yet", result.stderr)
        self.assertEqual(self.calls(), [])

    def test_the_make_variable_in_the_environment_names_the_right_one(self):
        result = self.android("boot", ANDROID_ENGINE="apksim")
        self.assertEqual(result.returncode, 2)
        self.assertIn("set BAUKIT_QA_ANDROID_ENGINE", result.stderr)
        self.assertEqual(self.calls(), [])

    def test_a_failing_engine_is_not_replaced_by_another(self):
        result = self.android("start", BAUKIT_QA_ANDROID_ENGINE="apksim", ENGINE_FAILURE="start")
        self.assertEqual(result.returncode, 7)
        self.assertEqual(self.calls(), ["apksim version", "apksim start"])

    def test_the_chosen_engine_answers_each_question(self):
        environment = {"BAUKIT_QA_ANDROID_ENGINE": "apksim"}
        self.assertEqual(self.android("serial", **environment).stdout, "apksim-device\n")
        self.android("logs", "apksim-device", **environment)
        self.android("install", **environment)
        self.assertEqual(
            self.calls(), ["apksim serial", "apksim logs apksim-device", "apksim install"]
        )

    def test_the_calls_of_run_maestro_reach_the_engine_with_every_argument(self):
        flow = [f"--env=N{number}=a b" for number in range(12)]
        calls = (
            ("devices",),
            ("keyboard", "one"),
            ("attached", "one"),
            ("connect", "one"),
            ("await", "5", "one", "two"),
            ("unready", "one", "two"),
            ("open-log", "one"),
            ("follow-log", "one"),
            ("processes", "one", "app"),
            ("check-log", "one", "log", "app", "41", "42"),
            ("maestro", "one", "test", *flow, "smoke.yaml"),
        )
        for call in calls:
            with self.subTest(call[0]):
                result = self.android(*call, BAUKIT_QA_ANDROID_ENGINE="apksim")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.calls(), [f"apksim {' '.join(call)}"])

    def test_a_wrong_call_prints_the_usage(self):
        for arguments in (
            (),
            ("restart",),
            ("logs",),
            ("start", "now"),
            ("await", "5"),
            ("unready",),
            ("check-log", "one", "log"),
            ("maestro", "one", "test"),
        ):
            result = self.android(*arguments)
            self.assertEqual(result.returncode, 2)
            self.assertIn("usage:", result.stderr)

    def test_the_cli_knows_the_same_engines(self):
        script = (MOBILE / "scripts/qa/android.sh").read_text()
        source = (REPOSITORY / "cli/src/gate_settings/android_engine.rs").read_text()
        (known,) = re.findall(r"^known_engines=\((.+)\)$", script, re.MULTILINE)
        (variants,) = re.findall(r"pub enum AndroidEngine \{(.+?)\}", source, re.DOTALL)
        self.assertEqual(known.split(), re.findall(r"\w+", variants.lower()))


class AndroidEngineStopTests(AndroidEngineCase):
    def test_down_stops_every_engine_whatever_the_setting_says_now(self):
        for value in ("google", "apksim", "gogle"):
            with self.subTest(value=value):
                self.setting(value)
                result = self.android("stop", ANDROID_ENGINE="other")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.calls(), ["apksim stop", "google stop"])

    def test_down_works_with_settings_nobody_can_read(self):
        (self.root / "baukit.toml").write_text("[quality\n")
        self.assertEqual(self.android("stop").returncode, 0)
        self.assertEqual(self.calls(), ["apksim stop", "google stop"])

    def test_a_failed_stop_does_not_keep_the_other_engine_running(self):
        (self.scripts / "android-engine-google.sh").write_text(
            'echo "google $*" >>"$ENGINE_CALLS"\n'
        )
        result = self.android("stop", ENGINE_FAILURE="stop")
        self.assertEqual(result.returncode, 7)
        self.assertEqual(self.calls(), ["apksim stop", "google stop"])


class GoogleEngineTests(AndroidEngineCase):
    engines = ()

    def setUp(self):
        super().setUp()
        shutil.copyfile(
            MOBILE / "scripts/qa/android-engine-google.sh",
            self.scripts / "android-engine-google.sh",
        )
        (self.scripts / "android-env.sh").write_text('echo "env $* $$" >>"$ENGINE_CALLS"\n')
        (self.scripts / "android-adb.py").write_text(
            "import os, sys\n"
            "with open(os.environ['ENGINE_CALLS'], 'a') as calls:\n"
            "    print(*sys.argv[1:], file=calls)\n"
        )
        self.state = self.root / "mobile/.qa"
        self.state.mkdir()
        (self.state / "android-serial").write_text("emulator-5556\nemulator-5558\n")
        self.sdk = self.root / "sdk"
        (self.sdk / "emulator").mkdir(parents=True)
        (self.sdk / "emulator/source.properties").write_text(
            "Pkg.Path=emulator\nPkg.Revision=37.3.10\n"
        )
        self.environment["ANDROID_HOME"] = str(self.sdk)
        self.environment.pop("ANDROID_SDK_ROOT", None)

    def test_the_actions_run_the_emulator_script_in_the_same_process(self):
        for action, expected in (
            ("start", "start"),
            ("boot", "boot"),
            ("install", "prepare"),
            ("stop", "stop"),
        ):
            with self.subTest(action=action):
                result = run_process(
                    [
                        "bash",
                        "-c",
                        f'echo $$; exec bash "$0" {action}',
                        self.scripts / "android.sh",
                    ],
                    env=self.environment,
                    capture_output=True,
                    text=True,
                    check=True,
                )
                pid = result.stdout.splitlines()[0]
                self.assertEqual(self.calls(), [f"env {expected} {pid}"])

    def test_serial_checks_the_devices_and_prints_them(self):
        self.assertEqual(self.android("serial").stdout, "emulator-5556\nemulator-5558\n")
        (self.scripts / "android-env.sh").write_text("exit 1\n")
        failed = self.android("serial")
        self.assertEqual((failed.returncode, failed.stdout), (1, ""))

    def test_logs_asks_one_device(self):
        self.assertEqual(self.android("logs", "emulator-5558").returncode, 0)
        adb = self.sdk / "platform-tools/adb"
        self.assertEqual(self.calls(), [f"{adb} -s emulator-5558 logcat -d -v threadtime"])
        self.assertEqual(self.android("logs", "emulator-5558; reboot").returncode, 2)

    def test_the_version_is_the_installed_emulator_or_the_leased_devices(self):
        prefix = "qa: Android engine google"
        self.assertEqual(self.android("version").stdout, f"{prefix} 37.3.10\n")
        broker = {"BAUKIT_QA_DEVICE_BROKER": "http://broker.invalid"}
        self.assertEqual(self.android("version", **broker).stdout, f"{prefix} on leased devices\n")
        (self.state / "android-local").touch()
        self.assertEqual(self.android("version", **broker).stdout, f"{prefix} 37.3.10\n")
        (self.sdk / "emulator/source.properties").unlink()
        self.assertEqual(self.android("version").stdout, f"{prefix} (no emulator package found)\n")


class MaestroEngineReportTests(unittest.TestCase):
    setUp = qa.AndroidQaTests.setUp
    executable = qa.AndroidQaTests.executable
    owned = qa.AndroidQaTests.owned
    run_script = qa.AndroidQaTests.run_script
    flow_tree = qa.AndroidQaTests.flow_tree

    def test_a_run_names_its_engine_first_last_and_in_the_report(self):
        self.owned()
        self.flow_tree({".maestro/smoke.yaml": "appId: test\n---\n- launchApp\n"})
        properties = self.sdk / "emulator/source.properties"
        properties.parent.mkdir(parents=True, exist_ok=True)
        properties.write_text("Pkg.Revision=37.3.10\n")
        reports = self.root / "reports/android-e2e"
        for status in (0, 1):
            with self.subTest(status=status):
                self.executable(self.tools / "maestro", f"exit {status}\n")
                result = self.run_script(
                    "run-maestro.sh", "android", BAUKIT_GATE_TEST_REPORT_DIR=str(reports)
                )
                self.assertEqual(result.returncode, status, result.stderr)
                lines = result.stdout.splitlines()
                expected = "qa: Android engine google 37.3.10"
                self.assertEqual((lines[0], lines[-1]), (expected, expected))
                for folder in (self.mobile / "maestro-debug", reports):
                    self.assertEqual((folder / "android-engine.txt").read_text(), f"{expected}\n")


class ConformanceEngineTests(unittest.TestCase):
    def test_another_engine_stops_the_conformance_run_before_it_writes_anything(self):
        with tempfile.TemporaryDirectory() as directory:
            script = REPOSITORY / "scripts/expo-android-conformance.sh"
            example = Path(directory) / "examples/app"
            example.mkdir(parents=True)
            for engine, message in (("apksim", "apksim"), ("gogle", "unknown Android engine")):
                result = run_process(
                    ["bash", "-c", 'source "$1"; expo_android_init "$2" app', "", script, example],
                    env=os.environ | {"BAUKIT_QA_ANDROID_ENGINE": engine},
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(message, result.stderr)
                self.assertEqual(list(example.iterdir()), [])


class AndroidEngineCallerTests(unittest.TestCase):
    CALLERS = (
        "Makefile",
        "templates/backend/Makefile",
        "templates/mobile/mobile/Makefile",
        "templates/common/__strict__/scripts/quality-gate.sh",
    )

    def test_gate_and_makefiles_call_only_the_interface(self):
        for name in self.CALLERS:
            found = re.findall(
                r"android-(?:env|broker|engine-\w+)\.sh", (REPOSITORY / name).read_text()
            )
            self.assertEqual(found, [], name)

    def test_run_maestro_reaches_android_only_through_the_interface(self):
        source = (MOBILE / "scripts/qa/run-maestro.sh").read_text()
        found = re.findall(
            r"android-(?!engine\.txt)[\w-]+\.\w+|\$adb|sdk_root|platform-tools", source
        )
        self.assertEqual(found, [])


if __name__ == "__main__":
    unittest.main()
