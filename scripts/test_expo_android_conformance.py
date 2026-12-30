from __future__ import annotations

import fcntl
import json
import os
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

from process_runner import run_process, start_process
from test_android_host_lock import HOST_LOCK, RELEASE_TIMEOUT_SECONDS
from test_android_qa import free_relay_console_port, listen_on, process_running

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


RUNNER_LIVES = 'kill -0 "$TEST_RUNNER_PID" || exit 1'
JOB_LIVES = 'kill -0 $! 2>/dev/null || { cat "$artifacts"/*.log >&2; exit 1; }'


def end_if_running(pid: int) -> None:
    if process_running(pid):
        os.kill(pid, signal.SIGKILL)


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
        for setting in ("BAUKIT_ANDROID_PHASE", "BAUKIT_TYPESCRIPT_BUILT"):
            environment.pop(setting, None)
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
            f"pnpm --dir {self.root}/typescript --filter @baukit/data-contracts... run build",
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
        native_jobs_init = (
            SCRIPT.parent.parent / "templates/mobile/mobile/scripts/qa/native-jobs.init.gradle"
        )
        environment = {
            k: v
            for k, v in os.environ.items()
            if k not in ("BAUKIT_ANDROID_ARCH", "BAUKIT_QA_GRADLE_WORKERS")
        }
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
            "-Dorg.gradle.jvmargs=-Xmx4096m -XX:MaxMetaspaceSize=1536m -XX:+UseParallelGC "
            "-XX:ActiveProcessorCount=2 -Pkotlin.compiler.execution.strategy=in-process "
            f"--max-workers 2 --init-script {native_jobs_init} "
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
    def run_driver(
        self, body: str, serial: str = "", extra_env: dict[str, str] | None = None
    ) -> subprocess.CompletedProcess[str]:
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
        environment["XDG_CACHE_HOME"] = str(Path(directory.name) / "cache")
        environment["TEST_RUNNER_PID"] = str(os.getpid())
        if serial:
            environment["ANDROID_SERIAL"] = serial
        if extra_env:
            environment.update(extra_env)
        return run_process(
            ["bash", "-c", driver, "test", str(SCRIPT), str(example)],
            env=environment,
            text=True,
            capture_output=True,
            check=False,
        )

    def test_picks_a_free_port_that_every_adb_server_scans(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        listen_on(Path(directory.name), 5584, 5583)

        result = self.run_driver(
            'expo_android_pick_serial\necho "$android_serial"\n',
            extra_env={"BAUKIT_QA_PROC_ROOT": directory.name},
        )

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "emulator-5580")

    def test_an_emulator_run_waits_for_another_projects_emulators(self) -> None:
        other = 'python3 "$EMULATOR_HOST_LOCK_SCRIPT" acquire "$EMULATOR_HOST_LOCK" $$ /other 0\n'
        blocked = self.run_driver(
            other + "expo_android_acquire_host\n",
            extra_env={"BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS": "0"},
        )
        self.assertNotEqual(blocked.returncode, 0)
        self.assertIn("the Android emulators of /other (pid ", blocked.stderr)

        released = self.run_driver("expo_android_acquire_host\nexpo_android_cleanup\n" + other)
        self.assertEqual(released.returncode, 0, released.stderr)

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
            "EMULATOR_EXIT_SECONDS=1\nadb() { :; }\n"
            'while kill -0 "$TEST_RUNNER_PID"; do sleep 0.1; done &\nemulator_pid=$!\n'
            "android_serial=emulator-5554\nstart=$SECONDS\nexpo_android_cleanup\n"
            'kill -0 "$emulator_pid" 2>/dev/null && exit 3\necho $((SECONDS - start))\n'
        )

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertLess(int(result.stdout.strip()), 10)


class ExpoAndroidSnapshotTest(unittest.TestCase):
    ADB = """#!/usr/bin/env bash
printf 'adb %s\\n' "$*" >> "$EVENTS"
case "$*" in
  *'get-state') [[ -e "$EVENTS.broken" || -e "$EVENTS.hangs" ]] || echo device ;;
  *'getprop sys.boot_completed') echo 1 ;;
  *'pidof com.android.systemui') echo 321 ;;
  *'dumpsys window displays')
    if [[ -e "$EVENTS.anr" ]]; then
      echo '  mCurrentFocus=Window{1 u0 Application Not Responding: com.android.systemui}'
    else
      echo '  mCurrentFocus=Window{1 u0 launcher}'
    fi
    ;;
  *'am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS') rm -f "$EVENTS.anr" ;;
  *'dumpsys activity service '*)
    [[ -e "$EVENTS.stuck" ]] || echo 'SERVICE com.android.systemui/.keyguard.KeyguardService 1'
    ;;
  *'cmd package bg-dexopt-job') [[ -z "${ANR_WHILE_SETTLING:-}" ]] || touch "$EVENTS.anr" ;;
  *'cat /proc/stat') printf 'cpu  10 0 10 80 0 0 0 0 0 0\\ncpu0 10 0 10 80 0 0 0 0 0 0\\n' ;;
  *'emu avd snapshot save '*) echo "$SAVE_REPLY" ;;
esac
"""
    EMULATOR = """#!/usr/bin/env bash
printf 'emulator %s\\n' "$*" >> "$EVENTS"
[[ ! -e "$EVENTS.broken" ]] || exit 134
while [[ -f "$EVENTS" ]] && kill -0 "$TEST_RUNNER_PID"; do sleep 0.1; done
"""

    # A container is a file that holds its label. It outlives its client, like a real one.
    DOCKER = """#!/usr/bin/env bash
printf 'docker %s\\n' "$*" >> "$EVENTS"
containers="$EVENTS.containers"
mkdir -p "$containers"
case "$1" in
  image) [[ -z "${PULL_FAILURE:-}" ]] || exit 1 ;;
  pull)
    if [[ "$(grep -c '^docker pull ' "$EVENTS")" -eq 1 ]]; then
      echo "$PULL_FAILURE" >&2
      exit 1
    fi
    ;;
  run)
    while (($#)); do
      case "$1" in
        --name) name="$2" ;;
        --label) label="$2" ;;
      esac
      shift
    done
    echo "$label" > "$containers/$name"
    while [[ -e "$containers/$name" ]] && kill -0 "$TEST_RUNNER_PID"; do sleep 0.05; done
    ;;
  ps)
    [[ ! -e "$EVENTS.no-daemon" ]] || exit 1
    kill -0 "$TEST_RUNNER_PID" 2>/dev/null || exit 0
    cd "$containers" && grep -lx "${5#label=}" * 2>/dev/null
    exit 0
    ;;
  rm)
    [[ -z "${SECOND_SIGNAL:-}" ]] || python3 -c "$GO_CLIENT" "$RUN_GROUP" || exit
    [[ -e "$EVENTS.stubborn" ]] || { cd "$containers" && rm -f "${@:3}"; }
    ;;
esac
"""
    # A Go program handles SIGTERM even when its parent ignores it.
    GO_CLIENT = (
        "import os, signal, sys, time; name = signal.Signals[os.environ['SECOND_SIGNAL']]; "
        "signal.signal(name, lambda *_: sys.exit(1)); "
        "os.killpg(int(sys.argv[1]), name); time.sleep(0.2)"
    )
    WITH_KVM = "expo_android_can_use_kvm() { true; }\n"
    WITHOUT_KVM = "expo_android_can_use_kvm() { false; }\n"
    CONTAINER_RUNS = (
        f'until compgen -G "$EVENTS.containers/*" >/dev/null; do {RUNNER_LIVES}; {JOB_LIVES}; '
        "sleep 0.02; done\n"
    )
    KILLED_WITH_CLIENT = CONTAINER_RUNS + 'kill -KILL "$emulator_pid" $$\n'

    def setUp(self) -> None:
        for name in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
            self.addCleanup(signal.signal, name, signal.signal(name, signal.SIG_DFL))
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.addCleanup(self.end_lock_keeper)
        self.serial = f"emulator-{free_relay_console_port()}"
        self.events = self.root / "events"
        self.avd = self.root / "avd/test-api-36.avd"
        self.avd.mkdir(parents=True)
        (self.avd / "config.ini").write_text("hw.ramSize=2048\n")
        (self.root / "examples/conformance").mkdir(parents=True)
        for tool, body in (
            ("platform-tools/adb", self.ADB),
            ("emulator/emulator", self.EMULATOR),
            ("bin/docker", self.DOCKER),
        ):
            path = self.root / "sdk" / tool
            path.parent.mkdir(parents=True)
            path.write_text(body)
            path.chmod(0o755)

    def end_lock_keeper(self) -> None:
        """A boot without cleanup leaves the keeper, which would write its log while the folder goes."""
        lock = self.root / "cache/baukit/android-emulators.lock"
        self.assertEqual(HOST_LOCK.release(lock, str(self.root / "examples/conformance")), 0)

    def boot(
        self, save_reply: str, before: str = "", after: str = "", trap: str = "-", **settings: str
    ) -> subprocess.CompletedProcess[str]:
        self.events.unlink(missing_ok=True)
        driver = (
            'set -euo pipefail\nsource "$1"\nexpo_android_init "$2" dev.baukit.conformance\n'
            f"trap {trap} EXIT\n{self.WITH_KVM}{before}expo_android_boot\n{after}"
        )
        return run_process(
            [
                "bash",
                "-c",
                driver,
                "test",
                str(SCRIPT),
                str(self.root / "examples/conformance"),
            ],
            env={
                **os.environ,
                "PATH": f"{self.root / 'sdk/bin'}:{os.environ['PATH']}",
                "ANDROID_SDK_ROOT": str(self.root / "sdk"),
                "ANDROID_AVD_HOME": str(self.root / "avd"),
                "BAUKIT_ANDROID_AVD": "test-api-36",
                "XDG_CACHE_HOME": str(self.root / "cache"),
                "ANDROID_SERIAL": self.serial,
                "EVENTS": str(self.events),
                "TEST_RUNNER_PID": str(os.getpid()),
                "SAVE_REPLY": save_reply,
                "BAUKIT_QA_POLL_SECONDS": "0.01",
                **settings,
            },
            text=True,
            capture_output=True,
            check=False,
            start_new_session=True,
        )

    def saves(self) -> int:
        return self.events.read_text().count("snapshot save")

    def test_a_refused_save_fails_the_boot_and_leaves_no_ready_mark(self) -> None:
        boot = self.boot("KO: Device does not support snapshots")

        self.assertNotEqual(boot.returncode, 0)
        self.assertIn("KO: Device does not support snapshots", boot.stderr)
        self.assertEqual(list(self.avd.glob("*.ready")), [])

    def test_a_snapshot_that_kills_the_emulator_is_saved_anew_by_the_next_run(self) -> None:
        self.assertEqual(self.boot("OK").returncode, 0)
        broken = Path(f"{self.events}.broken")
        broken.touch()

        self.assertNotEqual(self.boot("OK").returncode, 0)
        broken.unlink()

        self.assertEqual(self.boot("OK").returncode, 0)
        self.assertEqual(self.saves(), 1)

    def test_a_snapshot_that_hangs_is_saved_anew_by_the_next_run(self) -> None:
        self.assertEqual(self.boot("OK").returncode, 0)
        hangs = Path(f"{self.events}.hangs")
        hangs.touch()

        hanging = self.boot("OK", "BOOT_SECONDS=1\n")
        self.assertNotEqual(hanging.returncode, 0)
        self.assertIn("Removed the ready mark of snapshot ", hanging.stderr)
        hangs.unlink()

        self.assertEqual(self.boot("OK").returncode, 0)
        self.assertEqual(self.saves(), 1)

    def assert_the_dialog_closed_before_the_save(self) -> None:
        events = self.events.read_text()
        self.assertEqual(events.count("CLOSE_SYSTEM_DIALOGS"), 1)
        self.assertLess(events.index("CLOSE_SYSTEM_DIALOGS"), events.index("snapshot save"))

    def test_a_dialog_over_the_first_boot_is_closed_before_the_save(self) -> None:
        Path(f"{self.events}.anr").touch()

        boot = self.boot("OK")

        self.assertEqual(boot.returncode, 0, boot.stderr)
        self.assert_the_dialog_closed_before_the_save()

    def test_a_dialog_that_opens_while_the_phone_settles_is_closed_before_the_save(self) -> None:
        boot = self.boot("OK", ANR_WHILE_SETTLING="1")

        self.assertEqual(boot.returncode, 0, boot.stderr)
        self.assert_the_dialog_closed_before_the_save()

    def test_a_phone_that_does_not_become_idle_is_not_saved(self) -> None:
        Path(f"{self.events}.stuck").touch()

        boot = self.boot("OK", BAUKIT_QA_IDLE_TIMEOUT_SECONDS="0.3")

        self.assertNotEqual(boot.returncode, 0)
        self.assertIn("did not become ready", boot.stderr)
        self.assertEqual(self.saves(), 0)
        self.assertEqual(list(self.avd.glob("*.ready")), [])

    def test_a_dialog_over_a_loaded_snapshot_is_closed(self) -> None:
        self.assertEqual(self.boot("OK").returncode, 0)
        dialog = Path(f"{self.events}.anr")
        dialog.touch()

        boot = self.boot("OK")

        self.assertEqual(boot.returncode, 0, boot.stderr)
        self.assertIn("closing an ANR dialog", boot.stderr)
        self.assertFalse(dialog.exists())
        self.assertEqual(self.saves(), 0)

    def test_a_loaded_snapshot_that_does_not_become_idle_is_saved_anew(self) -> None:
        self.assertEqual(self.boot("OK").returncode, 0)
        stuck = Path(f"{self.events}.stuck")
        stuck.touch()

        hanging = self.boot("OK", BAUKIT_QA_IDLE_TIMEOUT_SECONDS="0.3")
        self.assertNotEqual(hanging.returncode, 0)
        self.assertIn("Removed the ready mark of snapshot ", hanging.stderr)
        stuck.unlink()

        self.assertEqual(self.boot("OK").returncode, 0)
        self.assertEqual(self.saves(), 1)

    def test_a_missing_emulator_image_is_pulled_again_only_after_a_network_error(self) -> None:
        for failure, status, pulls in (("connection reset by peer", 0, 2), ("not found", 1, 1)):
            with self.subTest(failure):
                boot = self.boot(
                    "OK",
                    self.WITHOUT_KVM,
                    self.CONTAINER_RUNS,
                    trap="expo_android_cleanup",
                    PULL_FAILURE=failure,
                    DOCKER_RETRY_DELAY_SECONDS="0",
                )
                self.assertEqual(boot.returncode, status, boot.stderr)
                events = self.events.read_text()
                self.assertEqual(events.count("docker pull "), pulls)
                self.assertEqual(events.count("docker run "), int(status == 0))

    def test_a_killed_run_frees_the_host_lock_after_its_emulator_stopped(self) -> None:
        killed = self.boot("OK", after="kill -KILL $$\n")
        self.assertEqual(killed.returncode, -signal.SIGKILL)
        emulator = int((self.root / "examples/conformance/artifacts/emulator.pid").read_text())
        self.await_free_host_lock()
        self.assertFalse(process_running(emulator))

    @property
    def host_lock(self) -> Path:
        return self.root / "cache/baukit/android-emulators.lock"

    def containers(self) -> list[str]:
        return sorted(path.name for path in Path(f"{self.events}.containers").iterdir())

    def sessions(self) -> list[Path]:
        return list((self.root / "cache/baukit/emulator-containers").iterdir())

    def test_a_killed_run_frees_the_host_lock_after_its_container_stopped(self) -> None:
        killed = self.boot("OK", self.WITHOUT_KVM, self.KILLED_WITH_CLIENT)
        self.assertEqual(killed.returncode, -signal.SIGKILL, killed.stderr)
        self.await_free_host_lock()
        self.assertEqual(self.containers(), [])
        self.assertEqual(self.sessions(), [])

    def test_a_stopped_run_removes_its_container_also_when_a_second_signal_arrives(self) -> None:
        for name in ("SIGHUP", "SIGINT", "SIGTERM"):
            with self.subTest(name):
                stopped = self.boot(
                    "OK",
                    self.WITHOUT_KVM + "export RUN_GROUP=$$\n",
                    f"{self.CONTAINER_RUNS}kill -{name} $$\nexit 0\n",
                    trap="expo_android_cleanup",
                    SECOND_SIGNAL=name,
                    GO_CLIENT=self.GO_CLIENT,
                )
                self.assertEqual(stopped.returncode, 128 + signal.Signals[name], stopped.stderr)
                self.assertEqual((self.containers(), self.sessions()), ([], []))
                self.await_free_host_lock()
                self.assertEqual(self.events.read_text().count("docker rm "), 1, "started again")

    def stop_before_kept(self, pid: str, started: str, before: str = "", after: str = "") -> int:
        """Stops the run once `started` holds, right before it keeps the pid of that job."""
        waits = f"trap - DEBUG; until {started}; do {RUNNER_LIVES}; {JOB_LIVES}; sleep 0.02; done"
        stop = f'{waits}; jobs -p | tail -n 1 > "$EVENTS.job"; kill $$'
        at_the_gap = f"set -T\ntrap '[[ $BASH_COMMAND != {pid}=* ]] || {{ {stop}; }}' DEBUG\n"
        stopped = self.boot("OK", before + at_the_gap, after, trap="expo_android_cleanup")
        self.assertEqual(stopped.returncode, 128 + signal.SIGTERM, stopped.stderr)
        self.await_free_host_lock()
        return int(Path(f"{self.events}.job").read_text())

    def test_a_stop_before_the_run_keeps_the_pid_ends_the_emulator(self) -> None:
        for name, started, before in (
            ("process", 'grep -q "^emulator " "$EVENTS"', "EMULATOR_EXIT_SECONDS=1\n"),
            ("container", 'compgen -G "$EVENTS.containers/*" >/dev/null', self.WITHOUT_KVM),
            ("container client that starts", "true", self.WITHOUT_KVM),
        ):
            with self.subTest(name):
                emulator = self.stop_before_kept("emulator_pid", started, before)
                self.assertFalse(process_running(emulator))
                self.assertEqual(list(Path(f"{self.events}.containers").glob("*")), [])

    def test_a_stop_before_the_run_keeps_the_pid_ends_metro(self) -> None:
        metro = self.root / "sdk/bin/corepack"
        metro.write_text('#!/bin/sh\ntouch "$EVENTS.metro"\nexec sleep 60\n')
        without_a_group = self.root / "sdk/bin/setsid"
        without_a_group.write_text(metro.read_text())
        for path in (metro, without_a_group):
            path.chmod(0o755)
        for name in ("before it has a group of its own", "in its own group"):
            with self.subTest(name):
                Path(f"{self.events}.metro").unlink(missing_ok=True)
                pid = self.stop_before_kept(
                    "metro_pid",
                    '[[ -e "$EVENTS.metro" ]]',
                    "EMULATOR_EXIT_SECONDS=1\n",
                    "expo_android_start_metro\n",
                )
                self.addCleanup(end_if_running, pid)
                self.assertFalse(process_running(pid))
            without_a_group.unlink(missing_ok=True)

    def test_a_container_that_does_not_stop_keeps_the_host_lock(self) -> None:
        stubborn = Path(f"{self.events}.stubborn")
        for name, stop, status in (
            ("killed", self.KILLED_WITH_CLIENT, -signal.SIGKILL),
            ("signalled", f"{self.CONTAINER_RUNS}kill -TERM $$\nexit 0\n", 128 + signal.SIGTERM),
        ):
            with self.subTest(name):
                stubborn.touch()
                run = self.boot("OK", self.WITHOUT_KVM, stop, trap="expo_android_cleanup")
                self.assertEqual(run.returncode, status, run.stderr)
                self.assert_host_lock_waits_for_the_container(stubborn)

    def assert_host_lock_waits_for_the_container(self, stubborn: Path) -> None:
        deadline = time.monotonic() + RELEASE_TIMEOUT_SECONDS
        while "command" not in (holder := json.loads(self.host_lock.read_text())):
            self.assertLess(time.monotonic(), deadline, "no command is named")
            time.sleep(0.05)
        self.assertEqual(len(self.containers()), 1)
        self.assertTrue(holder["command"].endswith("/artifacts/android-env.sh"), holder)
        stubborn.unlink()
        stop = run_process(["sh", "-c", holder["command"]], env=self.docker_environment())
        self.assertEqual(stop.returncode, 0)
        self.assertEqual(self.containers(), [])
        self.host_lock.unlink()

    def docker_environment(self) -> dict[str, str]:
        path = f"{self.root / 'sdk/bin'}:{os.environ['PATH']}"
        runner = str(os.getpid())
        return {
            **os.environ,
            "PATH": path,
            "EVENTS": str(self.events),
            "TEST_RUNNER_PID": runner,
        }

    def test_a_run_in_a_gate_labels_its_container_with_the_session_of_the_gate(self) -> None:
        in_gate = {"BAUKIT_GATE_ANDROID_HOST_LOCK": "held", "BAUKIT_GATE_EMULATOR_SESSION": "s1"}
        self.boot("OK", self.WITHOUT_KVM, self.KILLED_WITH_CLIENT, **in_gate)
        self.assertEqual([path.name for path in self.sessions()], ["s1"])
        launch = next(line for line in self.events.read_text().splitlines() if "run --rm" in line)
        self.assertIn(" --label baukit.emulator-session=s1 ", launch)

        later = {**in_gate, "BAUKIT_GATE_EMULATOR_SESSION": "s2"}
        cleanup = "expo_android_cleanup"
        boot = self.boot("OK", self.WITHOUT_KVM, self.CONTAINER_RUNS, cleanup, **later)
        self.assertEqual(boot.returncode, 0, boot.stderr)
        self.assertEqual((self.containers(), self.sessions()), ([], []))

    def test_a_run_fails_when_its_container_does_not_stop(self) -> None:
        Path(f"{self.events}.stubborn").touch()
        gate = {"BAUKIT_GATE_ANDROID_HOST_LOCK": "held", "BAUKIT_GATE_EMULATOR_SESSION": "s1"}
        boot = self.boot(
            "OK", self.WITHOUT_KVM, self.CONTAINER_RUNS, trap="expo_android_cleanup", **gate
        )
        self.assertEqual(boot.returncode, 1)
        self.assertIn("Emulator containers still run: baukit-conformance-emulator-s1", boot.stderr)
        self.assertEqual([path.name for path in self.sessions()], ["s1"])
        Path(f"{self.events}.stubborn").unlink()
        shutil.rmtree(f"{self.events}.containers")

    def test_a_signal_ends_a_run_whose_container_does_not_stop_after_one_cleanup(self) -> None:
        stubborn = Path(f"{self.events}.stubborn")
        stubborn.touch()
        gate = {"BAUKIT_GATE_ANDROID_HOST_LOCK": "held", "BAUKIT_GATE_EMULATOR_SESSION": "s1"}
        for name in ("SIGHUP", "SIGINT", "SIGTERM"):
            with self.subTest(name):
                stopped = self.boot(
                    "OK",
                    self.WITHOUT_KVM,
                    f"{self.CONTAINER_RUNS}kill -{name} $$\nexit 0\n",
                    trap="expo_android_cleanup",
                    **gate,
                )
                self.assertEqual(stopped.returncode, 128 + signal.Signals[name], stopped.stderr)
                self.assertEqual(self.events.read_text().count("docker rm "), 1)
                self.assertEqual([path.name for path in self.sessions()], ["s1"])
                shutil.rmtree(f"{self.events}.containers")

    def await_free_host_lock(self) -> None:
        with self.host_lock.open("a") as lock:
            deadline = time.monotonic() + RELEASE_TIMEOUT_SECONDS
            while True:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    self.assertLess(time.monotonic(), deadline, "the lock stays held")
                    time.sleep(0.05)

    def test_the_stop_command_spares_a_process_that_reused_the_pid(self) -> None:
        stranger = start_process(["sleep", "60"])
        self.addCleanup(stranger.wait)
        self.addCleanup(stranger.kill)
        pid_file = self.root / "emulator.pid"
        pid_file.write_text(f"{stranger.pid}\n")
        stop = SCRIPT.with_name("expo-android-stop.sh")
        result = run_process(["bash", str(stop), str(pid_file), "test-api-36"], check=False)
        self.assertEqual(result.returncode, 0)
        self.assertIsNone(stranger.poll())

    def test_the_boot_waits_for_the_host_lock_and_holds_it(self) -> None:
        lock = self.root / "cache/baukit/android-emulators.lock"
        lock.parent.mkdir(parents=True)
        with lock.open("a") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            blocked = self.boot("OK", BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS="0")
            self.assertNotEqual(blocked.returncode, 0)
            self.assertIn("still hold", blocked.stderr)
            self.assertFalse(self.events.exists())

            in_gate = self.boot("OK", BAUKIT_GATE_ANDROID_HOST_LOCK="held")
            self.assertEqual(in_gate.returncode, 0, in_gate.stderr)

    def test_the_emulator_starts_behind_the_adb_relay(self) -> None:
        boot = self.boot("OK")

        self.assertEqual(boot.returncode, 0, boot.stderr)
        launch = next(line for line in self.events.read_text().splitlines() if "-avd" in line)
        self.assertRegex(launch, rf" -ports {self.serial.removeprefix('emulator-')},\d+ ")
        self.assertNotIn(" -port ", launch)

    def test_each_memory_size_gets_its_own_snapshot(self) -> None:
        for memory, saves in (("3072", 1), ("3072", 0), ("4096", 1)):
            boot = self.boot("OK", BAUKIT_ANDROID_MEMORY_MB=memory)
            self.assertEqual(boot.returncode, 0, boot.stderr)
            self.assertEqual(self.saves(), saves)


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
    "shell am start -n dev.baukit.conformance/.MainActivity"*) launch_app ;;
  esac
}
run_as() { (cd "$device" && "$@"); }
launch_app() {
  [[ -z "$START_ERROR" ]] || { echo "$START_ERROR"; return 0; }
  [[ -z "$APP_RESULT" ]] || printf '%s' "$APP_RESULT" > "$device/$RESULT_FILE"
}
expo_android_launch
expo_android_await_markers FAIL PASS GRANTED
"""

    def run_app(
        self, result: str, run_as: str = "run_as", start_error: str = ""
    ) -> subprocess.CompletedProcess[str]:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        example = Path(directory.name) / "examples/conformance"
        example.mkdir(parents=True)
        return run_process(
            ["bash", "-c", self.DRIVER, "test", str(SCRIPT), str(example)],
            env={
                **os.environ,
                "APP_RESULT": result,
                "RUN_AS": run_as,
                "START_ERROR": start_error,
            },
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

    def test_an_app_that_does_not_start_fails_without_the_wait_for_its_result(self) -> None:
        error = "Error: Activity class {dev.baukit.conformance/.MainActivity} does not exist."
        result = self.run_app("PASS\nGRANTED\n", start_error=error)

        self.assertEqual(result.returncode, 1)
        self.assertIn(error, result.stderr)
        self.assertNotIn("Timed out", result.stderr)

    def test_launch_fails_when_the_earlier_result_stays(self) -> None:
        result = self.run_app("PASS\nGRANTED\n", run_as="false")

        self.assertEqual(result.returncode, 1)
        self.assertNotIn("GRANTED", result.stdout)


class ExpoAndroidDeviceSuiteTest(unittest.TestCase):
    DEVICE_DRIVER = r"""
set -euo pipefail
source "$1"
expo_android_boot() { echo boot >> "$EVENTS"; android_serial=emulator-5554; }
expo_android_install() { echo install >> "$EVENTS"; }
expo_android_start_metro() { echo metro >> "$EVENTS"; }
expo_android_check_keyboard() { echo keyboard >> "$EVENTS"; return "${KEYBOARD_STATUS:-0}"; }
corepack() {
  printf 'corepack %s\n' "$*" >> "$EVENTS"
  if [[ "$*" == *"exec expo prebuild"* ]]; then
    mkdir -p "$example_dir/android"
    touch "$example_dir/android/gradlew"
    chmod +x "$example_dir/android/gradlew"
  fi
}
device="$2/device"
mkdir -p "$device/files"
adb() {
  shift 2
  printf 'adb %s\n' "$*" >> "$EVENTS"
  case "$*" in
    *"run-as dev.baukit.deviceconformance "*) (cd "$device" && "${@:4}") ;;
    "shell pm grant"*) echo granted > "$device/perm" ;;
    "shell pm revoke"*) echo denied > "$device/perm" ;;
    "shell am start -n dev.baukit.deviceconformance/.MainActivity"*)
      if [[ "$(cat "$device/perm" 2>/dev/null || true)" == granted ]]; then
        printf '%s\n' "$GRANTED_RESULT" > "$device/$RESULT_FILE"
      else
        printf '%s\n' "$DENIED_RESULT" > "$device/$RESULT_FILE"
      fi
      ;;
  esac
}
RESULT_SECONDS=2
expo_android_run_device "$2"
"""

    GRANTED = (
        'BAUKIT_HERMES_VECTORS_PASS {"zonedTime":152,"notificationPlan":88,"deviceZone":"UTC"}\n'
        'BAUKIT_SQLITE_CONFORMANCE_PASS {"passed":46}\n'
        'BAUKIT_NOTIFICATIONS_GRANTED_PASS {"permission":"granted","trigger":{"type":"date"}}'
    )
    DENIED = (
        'BAUKIT_HERMES_VECTORS_PASS {"zonedTime":152,"notificationPlan":88,"deviceZone":"UTC"}\n'
        'BAUKIT_NOTIFICATIONS_DENIED_PASS {"status":"denied","canAskAgain":false,"mapped":"denied"}'
    )

    def run_device(
        self,
        granted: str = GRANTED,
        denied: str = DENIED,
        counts_file: Path | None = None,
    ) -> tuple[subprocess.CompletedProcess[str], list[str]]:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        example = root / "examples/expo-device-conformance"
        example.mkdir(parents=True)
        events = root / "events"
        setup = root / "scripts/android-sdk-setup.sh"
        setup.parent.mkdir()
        setup.write_text('#!/bin/sh\necho sdk-setup >> "$EVENTS"\n', encoding="utf-8")
        setup.chmod(0o755)
        environment = {
            **os.environ,
            "EVENTS": str(events),
            "GRANTED_RESULT": granted,
            "DENIED_RESULT": denied,
            "BAUKIT_TYPESCRIPT_BUILT": "1",
        }
        environment.pop("BAUKIT_ANDROID_PHASE", None)
        if counts_file is not None:
            environment["BAUKIT_GATE_COUNTS"] = str(counts_file)
        else:
            environment.pop("BAUKIT_GATE_COUNTS", None)
        result = run_process(
            ["bash", "-c", self.DEVICE_DRIVER, "test", str(SCRIPT), str(example)],
            env=environment,
            text=True,
            capture_output=True,
            check=False,
        )
        lines = events.read_text(encoding="utf-8").splitlines() if events.exists() else []
        return result, lines

    def test_device_suite_runs_both_launches_in_one_session_and_records_counts(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            counts_file = Path(tmp) / "counts"
            result, events = self.run_device(counts_file=counts_file)

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(events.count("boot"), 1)
            self.assertEqual(events.count("install"), 1)
            self.assertEqual(events.count("metro"), 1)
            self.assertEqual(events.count("keyboard"), 1)
            self.assertIn(
                "adb shell pm grant dev.baukit.deviceconformance "
                "android.permission.POST_NOTIFICATIONS",
                events,
            )
            self.assertIn(
                "adb shell pm revoke dev.baukit.deviceconformance "
                "android.permission.POST_NOTIFICATIONS",
                events,
            )
            self.assertIn(
                "adb shell pm set-permission-flags dev.baukit.deviceconformance "
                "android.permission.POST_NOTIFICATIONS user-fixed",
                events,
            )
            self.assertEqual(
                counts_file.read_text(encoding="utf-8").splitlines(),
                [
                    "checked 46 SQLite conformance cases",
                    "checked 152 Hermes zoned-time vectors",
                    "checked 88 Hermes notification-plan vectors",
                    "checked 2 notification permission modes",
                ],
            )
            self.assertIn("288 total", result.stdout)

    def test_device_suite_fails_when_sqlite_marker_is_missing(self) -> None:
        granted_without_sqlite = (
            'BAUKIT_HERMES_VECTORS_PASS {"zonedTime":152,"notificationPlan":88}\n'
            'BAUKIT_NOTIFICATIONS_GRANTED_PASS {"permission":"granted"}'
        )
        result, _ = self.run_device(granted=granted_without_sqlite)

        self.assertEqual(result.returncode, 1)
        self.assertIn("BAUKIT_SQLITE_CONFORMANCE_PASS", result.stderr)

    def test_device_suite_fails_on_device_fail_marker(self) -> None:
        result, _ = self.run_device(granted="BAUKIT_DEVICE_CONFORMANCE_FAIL sqlite queue lock")

        self.assertEqual(result.returncode, 1)
        self.assertIn("sqlite queue lock", result.stderr)

    def test_device_suite_rejects_zero_or_disagreeing_counts(self) -> None:
        zero_vectors = (
            'BAUKIT_HERMES_VECTORS_PASS {"zonedTime":0,"notificationPlan":88}\n'
            'BAUKIT_SQLITE_CONFORMANCE_PASS {"passed":46}\n'
            'BAUKIT_NOTIFICATIONS_GRANTED_PASS {"permission":"granted"}'
        )
        result, _ = self.run_device(granted=zero_vectors)
        self.assertEqual(result.returncode, 1)
        self.assertIn("positive integer", result.stderr)

        mismatched_denied = (
            'BAUKIT_HERMES_VECTORS_PASS {"zonedTime":151,"notificationPlan":88}\n'
            'BAUKIT_NOTIFICATIONS_DENIED_PASS {"status":"denied"}'
        )
        result, _ = self.run_device(denied=mismatched_denied)
        self.assertEqual(result.returncode, 1)
        self.assertIn("disagreed", result.stderr)

    def test_conformance_packages_lists_all_suites_and_rejects_unknown(self) -> None:
        driver = r"""
set -euo pipefail
source "$1"
for suite in sqlite notifications device; do
  expo_conformance_packages "$suite"
  printf '%s=%s\n' "$suite" "${EXPO_CONFORMANCE_PACKAGES[*]}"
done
"""
        result = run_process(
            ["bash", "-c", driver, "test", str(SCRIPT.with_name("expo-conformance.sh"))],
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        output = dict(line.split("=", 1) for line in result.stdout.splitlines())
        self.assertIn("@baukit/data-contracts-expo-sqlite", output["sqlite"])
        self.assertIn("@baukit/notifications-expo", output["notifications"])
        for pkg in (
            "@baukit/a11y-core",
            "@baukit/async",
            "@baukit/data-contracts",
            "@baukit/data-contracts-expo-sqlite",
            "@baukit/localization-core",
            "@baukit/notifications-core",
            "@baukit/notifications-expo",
            "@baukit/type-guards",
        ):
            self.assertIn(pkg, output["device"])

        bad = run_process(
            [
                "bash",
                "-c",
                'set -euo pipefail; source "$1"; expo_conformance_packages bogus',
                "test",
                str(SCRIPT.with_name("expo-conformance.sh")),
            ],
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(bad.returncode, 2)


if __name__ == "__main__":
    unittest.main()
