from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

SCRIPT = Path(__file__).resolve().parent / "expo-android-conformance.sh"

DRIVER = r"""
set -euo pipefail
source "$1"
expo_android_init "$2" dev.baukit.conformance
corepack() {
  printf '%s\n' "$*" >> "$EVENTS"
  if [[ -n "${FAIL_COMMAND:-}" && "$*" == *"$FAIL_COMMAND"* ]]; then return 7; fi
  if [[ "$*" == *"exec expo prebuild"* ]]; then
    mkdir -p "$example_dir/android"
    touch "$example_dir/android/gradlew"
    chmod +x "$example_dir/android/gradlew"
  fi
}
adb() { printf 'adb %s\n' "$*" >> "$EVENTS"; }
expo_android_prepare @baukit/data-contracts
echo device-phase >> "$EVENTS"
"""


class ExpoAndroidPhaseTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.example = self.root / "examples/conformance"
        self.example.mkdir(parents=True)
        self.events = self.root / "events"
        setup = self.root / "scripts/android-sdk-setup.sh"
        setup.parent.mkdir()
        setup.write_text('#!/bin/sh\necho sdk-setup >> "$EVENTS"\n', encoding="utf-8")
        setup.chmod(0o755)

    def run_phase(
        self, phase: str | None = None, fail_command: str = ""
    ) -> subprocess.CompletedProcess[str]:
        environment = os.environ.copy()
        environment.pop("BAUKIT_ANDROID_PHASE", None)
        environment.update(EVENTS=str(self.events), FAIL_COMMAND=fail_command)
        if phase is not None:
            environment["BAUKIT_ANDROID_PHASE"] = phase
        return run_process(
            ["bash", "-c", DRIVER, "test", str(SCRIPT), str(self.example)],
            env=environment,
            text=True,
            capture_output=True,
            check=False,
        )

    def read_events(self) -> list[str]:
        return self.events.read_text().splitlines() if self.events.exists() else []

    def preparation_events(self) -> list[str]:
        return [
            "sdk-setup",
            f"pnpm --dir {self.root}/typescript install --frozen-lockfile",
            f"pnpm --dir {self.root}/typescript --filter @baukit/data-contracts run build",
            f"pnpm --dir {self.example} install --frozen-lockfile",
            f"pnpm --dir {self.example} run typecheck",
            f"pnpm --dir {self.example} exec expo prebuild --clean --platform android",
        ]

    def test_default_phase_prepares_then_continues_to_device_checks(self) -> None:
        result = self.run_phase()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.read_events(), self.preparation_events() + ["device-phase"])

    def test_prepare_phase_creates_wrapper_without_running_device_checks(self) -> None:
        result = self.run_phase("prepare")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(os.access(self.example / "android/gradlew", os.X_OK))
        self.assertEqual(self.read_events(), self.preparation_events())

        result = self.run_phase("run")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.read_events(), self.preparation_events() + ["device-phase"])

    def test_run_phase_rejects_a_missing_prebuild(self) -> None:
        result = self.run_phase("run")

        self.assertEqual(result.returncode, 1)
        self.assertIn("Prepare the Android project", result.stderr)
        self.assertEqual(self.read_events(), [])

    def test_invalid_phase_fails_before_preparation_or_device_checks(self) -> None:
        result = self.run_phase("invalid")

        self.assertEqual(result.returncode, 2)
        self.assertIn("BAUKIT_ANDROID_PHASE must be all, prepare, or run", result.stderr)
        self.assertEqual(self.read_events(), [])

    def test_debug_build_sets_loopback_without_host_interface_discovery(self) -> None:
        wrapper = self.example / "android/gradlew"
        wrapper.parent.mkdir()
        wrapper.write_text('#!/bin/sh\nprintf "gradle %s\\n" "$*" >> "$EVENTS"\n')
        wrapper.chmod(0o755)
        driver = r"""
set -euo pipefail
source "$1"
expo_android_init "$2" dev.baukit.conformance
adb() { printf 'adb %s\n' "$*" >> "$EVENTS"; }
expo_android_install
"""
        build_cache_init = (
            SCRIPT.parent.parent / "templates/mobile/mobile/scripts/qa/build-cache.init.gradle"
        )
        environment = {k: v for k, v in os.environ.items() if k != "BAUKIT_ANDROID_ARCH"}
        environment["EVENTS"] = str(self.events)
        result = run_process(
            ["bash", "-c", driver, "test", str(SCRIPT), str(self.example)],
            env=environment,
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.read_events()[0],
            f"gradle -p {self.example}/android --no-daemon --stacktrace --warning-mode all "
            f"--build-cache --init-script {build_cache_init} "
            "-PreactNativeDevServerIp=127.0.0.1 -PreactNativeArchitectures=x86_64 assembleDebug",
        )

    def test_debug_build_honors_android_arch_override(self) -> None:
        wrapper = self.example / "android/gradlew"
        wrapper.parent.mkdir()
        wrapper.write_text('#!/bin/sh\nprintf "gradle %s\\n" "$*" >> "$EVENTS"\n')
        wrapper.chmod(0o755)
        driver = r"""
set -euo pipefail
source "$1"
expo_android_init "$2" dev.baukit.conformance
adb() { printf 'adb %s\n' "$*" >> "$EVENTS"; }
expo_android_install
"""
        result = run_process(
            ["bash", "-c", driver, "test", str(SCRIPT), str(self.example)],
            env={
                **os.environ,
                "EVENTS": str(self.events),
                "BAUKIT_ANDROID_ARCH": "armeabi-v7a,arm64-v8a",
            },
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "-PreactNativeArchitectures=armeabi-v7a,arm64-v8a assembleDebug",
            self.read_events()[0],
        )

    def test_preparation_failures_stop_both_all_and_prepare_phases(self) -> None:
        for phase in ("all", "prepare"):
            for command in ("install --frozen-lockfile", "exec expo prebuild"):
                with self.subTest(phase=phase, command=command):
                    self.events.unlink(missing_ok=True)
                    result = self.run_phase(phase, command)

                    self.assertEqual(result.returncode, 7)
                    self.assertNotIn("device-phase", self.read_events())
                    self.assertFalse(any(event.startswith("adb ") for event in self.read_events()))

    def test_debug_build_grants_native_access_and_preserves_jvm_options(self) -> None:
        wrapper = self.example / "android/gradlew"
        wrapper.parent.mkdir()
        wrapper.write_text(
            '#!/bin/sh\nprintf "java-options %s\\n" "$JAVA_TOOL_OPTIONS" >> "$EVENTS"\n'
        )
        wrapper.chmod(0o755)
        driver = r"""
set -euo pipefail
source "$1"
expo_android_init "$2" dev.baukit.conformance
adb() { printf 'adb %s\n' "$*" >> "$EVENTS"; }
expo_android_install
printf 'caller-options %s\n' "${JAVA_TOOL_OPTIONS:-}" >> "$EVENTS"
"""
        for options in ("", "-Dqa.test=1"):
            with self.subTest(options=options):
                self.events.unlink(missing_ok=True)
                result = run_process(
                    ["bash", "-c", driver, "test", str(SCRIPT), str(self.example)],
                    env={**os.environ, "EVENTS": str(self.events), "JAVA_TOOL_OPTIONS": options},
                    text=True,
                    capture_output=True,
                    check=False,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                expected = f"{options} " if options else ""
                self.assertEqual(
                    self.read_events()[0],
                    f"java-options {expected}--enable-native-access=ALL-UNNAMED",
                )
                self.assertEqual(self.read_events()[-1], f"caller-options {options}")


class ExpoAndroidSerialTest(unittest.TestCase):
    def run_driver(self, body: str, serial: str = "") -> subprocess.CompletedProcess[str]:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        example = Path(directory.name) / "examples/conformance"
        example.mkdir(parents=True)
        driver = (
            'set -euo pipefail\nsource "$1"\nexpo_android_init "$2" '
            "dev.baukit.conformance\ntrap - EXIT\n" + body
        )
        environment = os.environ.copy()
        environment.pop("ANDROID_SERIAL", None)
        if serial:
            environment["ANDROID_SERIAL"] = serial
        return run_process(
            ["bash", "-c", driver, "test", str(SCRIPT), str(example)],
            env=environment,
            text=True,
            capture_output=True,
            check=False,
        )

    def test_picks_the_first_port_no_attached_device_uses(self) -> None:
        result = self.run_driver(
            "adb() { printf 'List of devices "
            "attached\\nemulator-5554\\tdevice\\nemulator-5556\\tdevice\\n'; }\n"
            'expo_android_pick_serial\necho "$android_serial"\n'
        )

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "emulator-5558")

    def test_honors_android_serial_and_pins_every_adb_call(self) -> None:
        result = self.run_driver(
            'adb() { echo "adb $*"; }\nexpo_android_pick_serial\nexpo_adb emu kill\n',
            serial="emulator-5590",
        )

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "adb -s emulator-5590 emu kill")

    def test_rejects_a_non_emulator_serial(self) -> None:
        result = self.run_driver("", serial="R58M12345")

        self.assertEqual(result.returncode, 1)
        self.assertIn("ANDROID_SERIAL must name an emulator", result.stderr)

    def test_cleanup_kills_an_emulator_that_ignores_emu_kill(self) -> None:
        result = self.run_driver(
            "EMULATOR_EXIT_SECONDS=1\nadb() { :; }\nsleep 600 &\nemulator_pid=$!\n"
            "android_serial=emulator-5554\nstart=$SECONDS\nexpo_android_cleanup\n"
            'kill -0 "$emulator_pid" 2>/dev/null && exit 3\necho $((SECONDS - start))\n'
        )

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertLess(int(result.stdout.strip()), 10)


class ExpoAndroidResultTest(unittest.TestCase):
    """The fake device keeps the app's data in a directory, and launching runs `launch_app`."""

    DRIVER = r"""
set -euo pipefail
source "$1"
expo_android_init "$2" dev.baukit.conformance
trap - EXIT
RESULT_SECONDS=1
android_serial=emulator-5554
device="$2/device"
mkdir -p "$device/files"
printf 'PASS GRANTED earlier run\n' > "$device/$RESULT_FILE"
adb() {
  shift 2
  case "$*" in
    *"run-as dev.baukit.conformance "*) ${RUN_AS:-run_as} "${@:4}" ;;
    "shell monkey"*) launch_app ;;
  esac
}
run_as() { (cd "$device" && "$@"); }
launch_app() {
  [[ -z "$APP_RESULT" ]] || printf '%s' "$APP_RESULT" > "$device/$RESULT_FILE"
}
expo_android_launch
expo_android_await_markers FAIL PASS GRANTED
"""

    def run_app(self, result: str, run_as: str = "run_as") -> subprocess.CompletedProcess[str]:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        example = Path(directory.name) / "examples/conformance"
        example.mkdir(parents=True)
        return run_process(
            ["bash", "-c", self.DRIVER, "test", str(SCRIPT), str(example)],
            env={**os.environ, "APP_RESULT": result, "RUN_AS": run_as},
            text=True,
            capture_output=True,
            check=False,
        )

    def test_every_marker_passes(self) -> None:
        result = self.run_app("PASS 33\nGRANTED\n")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "PASS 33\nGRANTED\n")

    def test_failure_marker_fails_with_the_whole_result(self) -> None:
        result = self.run_app("PASS\nGRANTED\nFAIL record CRUD\n")

        self.assertEqual(result.returncode, 1)
        self.assertIn("FAIL record CRUD", result.stderr)

    def test_missing_marker_times_out(self) -> None:
        result = self.run_app("PASS\n")

        self.assertEqual(result.returncode, 1)
        self.assertIn("Timed out waiting for: PASS GRANTED", result.stderr)

    def test_no_result_times_out_and_an_earlier_one_does_not_count(self) -> None:
        result = self.run_app("")

        self.assertEqual(result.returncode, 1)
        self.assertIn("Timed out waiting for: PASS GRANTED", result.stderr)
        self.assertNotIn("earlier run", result.stdout + result.stderr)

    def test_launch_fails_when_the_earlier_result_stays(self) -> None:
        result = self.run_app("PASS\nGRANTED\n", run_as="false")

        self.assertEqual(result.returncode, 1)
        self.assertNotIn("GRANTED", result.stdout)


if __name__ == "__main__":
    unittest.main()
