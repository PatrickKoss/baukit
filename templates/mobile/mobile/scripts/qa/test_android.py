import contextlib
import fcntl
import importlib.util
import io
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

SCRIPTS = Path(__file__).resolve().parent
AUTH_ENABLED: bool = "{{ context.auth_enabled }}".lower() == "true"
AUTH_OIDC: bool = "{{ context.auth_oidc }}".lower() == "true"
HAS_BACKEND: bool = "{{ context.backend }}".lower() == "true"
CALLER_SETTING_PREFIXES = ("BAUKIT_", "CCACHE_", "EXPO_", "PRUEFSTAND_", "RCT_USE_", "pnpm_config_")
CALLER_SETTINGS = (
    "APP_VARIANT",
    "CARGO_TARGET_DIR",
    "JAVA_TOOL_OPTIONS",
    "MAESTRO_DIR",
    "USE_CCACHE",
)
BROKER = "https://pruefstand.invalid"
LEASE_DEADLINE_SECONDS = 30
SCRIPT_DEADLINE_SECONDS = 60
POLL_INTERVAL_SECONDS = 0.05
FAKE_BLOCKING_PRUEFSTAND = r"""
printf '%s\n' "$*" >> "$EVENTS"
[[ "$1" == lease ]] || exit 0
trap 'echo "lease got SIGTERM" >> "$EVENTS"; exit 143' TERM
echo "ANDROID_SERIAL=10.0.0.1:5555 LEASE_ID=lease-1 EXPIRES_AT=2026-11-24T12:00:00Z"
echo "$$" > "$LEASE_CLIENT_PID.tmp"
mv "$LEASE_CLIENT_PID.tmp" "$LEASE_CLIENT_PID"
while kill -0 "$TEST_RUNNER_PID"; do sleep 0.1; done
"""


def caller_environment() -> dict[str, str]:
    return {
        name: value
        for name, value in os.environ.items()
        if not name.startswith(CALLER_SETTING_PREFIXES) and name not in CALLER_SETTINGS
    }


def process_running(pid: int) -> bool:
    result = subprocess.run(
        ["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True, check=False
    )
    return result.returncode == 0 and not result.stdout.strip().startswith("Z")


def process_group_running(group: int) -> bool:
    result = subprocess.run(
        ["ps", "-axo", "pgid=,stat="], capture_output=True, text=True, check=True
    )
    rows = (line.split() for line in result.stdout.splitlines())
    return any(row[0] == str(group) and not row[1].startswith("Z") for row in rows)


def await_condition(condition, message: str) -> None:
    deadline = time.monotonic() + LEASE_DEADLINE_SECONDS
    while not condition():
        if time.monotonic() >= deadline:
            raise AssertionError(message)
        time.sleep(POLL_INTERVAL_SECONDS)


def load_android_adb():
    spec = importlib.util.spec_from_file_location("android_adb", SCRIPTS / "android-adb.py")
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def write_proc(proc: Path, load: str, available_kib: int = 900, psi_cpu: str = "0.00") -> Path:
    load1, runnable = load.split()
    (proc / "pressure").mkdir(parents=True, exist_ok=True)
    (proc / "loadavg").write_text(f"{load1} {load1} {load1} {runnable} 4242\n")
    (proc / "meminfo").write_text(f"MemTotal: 1000 kB\nMemAvailable: {available_kib} kB\n")
    (proc / "pressure/cpu").write_text(f"some avg10={psi_cpu} avg60=0.00 avg300=0.00 total=1\n")
    return proc


class AndroidScriptsTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.scripts = self.root / "mobile/scripts/qa"
        shutil.copytree(SCRIPTS, self.scripts, ignore=shutil.ignore_patterns("local.sh"))
        (self.scripts / "android-emulator.sh").write_text('exec "$@"\n')
        (self.scripts / "local.sh").write_text("# shellcheck shell=bash\n")
        shutil.copyfile(SCRIPTS.parent / "android-java.sh", self.scripts.parent / "android-java.sh")
        self.sdk = self.root / "sdk"
        self.avds = self.root / "avds"
        self.events = self.root / "events"
        self.environment = {
            **caller_environment(),
            "TEST_RUNNER_PID": str(os.getpid()),
            "ANDROID_HOME": str(self.sdk),
            "ANDROID_SDK_ROOT": str(self.sdk),
            "ANDROID_AVD_HOME": str(self.avds),
            "BAUKIT_QA_ANDROID_AVD": "test-qa",
            "BAUKIT_QA_ANDROID_ARCHITECTURE": "x86_64",
            "BAUKIT_QA_SKIP_BUILD": "1",
            "BAUKIT_QA_ANDROID_WARM_POOL": "0",
            "XDG_CACHE_HOME": str(self.root / "xdg-cache"),
            "EVENTS": str(self.events),
            "BAUKIT_QA_ANDROID_MAX_LOAD_PER_CORE": "1000",
            "BAUKIT_QA_DEVICE_OWNER_PID": str(os.getpid()),
        }
        self.environment["BAUKIT_QA_PROC_ROOT"] = str(write_proc(self.root / "proc", "0.00 1/100"))
        node_dir = self.root / "node-bin"
        self.executable(node_dir / "node", 'printf "node %s\\n" "$*" >> "$EVENTS"\n')
        self.environment["PATH"] = str(node_dir) + os.pathsep + self.environment["PATH"]

    def prepare_sdk(self) -> Path:
        tools = self.sdk / "cmdline-tools/16111833/bin"
        self.executable(tools / "sdkmanager", "exit 0\n")
        self.executable(
            tools / "avdmanager",
            r"""
printf '%s\n' "$*" >> "$EVENTS"
config="$ANDROID_AVD_HOME/test-qa.avd/config.ini"
case "$1" in
  delete) rm -f "$config" ;;
  list) if [[ -f "$config" ]]; then echo "Name: test-qa"; fi ;;
  create)
    while [[ "$1" != --package ]]; do shift; done
    image="${2//;/\/}"
    mkdir -p "$(dirname "$config")"
    printf 'image.sysdir.1=%s/\nhw.device.name=pixel_6\nhw.ramSize=1536\nhw.keyboard=no\nhw.cpu.ncore=2\n' "$image" > "$config"
    ;;
esac
""",
        )
        config = self.avds / "test-qa.avd/config.ini"
        config.parent.mkdir(parents=True)
        return config

    def base_avd(self) -> None:
        config = self.avds / "test-qa.avd/config.ini"
        config.parent.mkdir(parents=True, exist_ok=True)
        config.write_text("hw.device.name=pixel_6\nhw.ramSize=1536\n")

    def executable(self, path: Path, content: str) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("#!/usr/bin/env bash\nset -eu\n" + content)
        path.chmod(0o755)

    def run_script(self, name: str, *arguments: str) -> None:
        result = subprocess.run(
            ["bash", str(self.scripts / name), *arguments],
            env=self.environment,
            capture_output=True,
            text=True,
            check=False,
            timeout=SCRIPT_DEADLINE_SECONDS,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_settings_of_the_caller_do_not_reach_the_scripts(self) -> None:
        leaked = {
            "BAUKIT_QA_DEVICE_BROKER": BROKER,
            "BAUKIT_QA_DEVICE_PORT_FORWARD": "k3d-lab",
            "PRUEFSTAND_URL": BROKER,
            "PRUEFSTAND_TOKEN": "test-token",
            "BAUKIT_QA_ANDROID_EMULATORS": "1",
            "BAUKIT_GATE_EMULATOR_CORES_GRANTED": "2",
            "BAUKIT_GATE_STEP": "scripts-tests",
            "BAUKIT_FORCE_PREBUILD": "1",
            "APP_VARIANT": "preview",
            "EXPO_PUBLIC_API_URL": BROKER,
            "CCACHE_DIR": "/nonexistent",
            "pnpm_config_verify_deps_before_run": "error",
        }
        with patch.dict(os.environ, leaked):
            self.setUp()
        self.assertFalse(set(leaked) & set(self.environment))

    def start_blocked_lease(self, **environment: str) -> tuple[subprocess.Popen, int]:
        self.executable(self.sdk / "platform-tools/adb", "exit 0\n")
        self.executable(self.root / "bin/pruefstand", FAKE_BLOCKING_PRUEFSTAND)
        self.events.write_text("")
        client_pid = self.root / "lease-client.pid"
        self.addCleanup(self.kill_pid_in, client_pid)
        with (self.root / "android-env.log").open("w") as log:
            script = subprocess.Popen(
                ["bash", str(self.scripts / "android-env.sh"), "boot"],
                env={
                    **self.environment,
                    "PATH": f"{self.root / 'bin'}:{self.environment['PATH']}",
                    "BAUKIT_QA_DEVICE_BROKER": BROKER,
                    "BAUKIT_QA_ANDROID_EMULATORS": "2",
                    "LEASE_CLIENT_PID": str(client_pid),
                    **environment,
                },
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
        self.addCleanup(self.stop_process_group, script)
        await_condition(client_pid.exists, "the lease client never started")
        return script, int(client_pid.read_text())

    @staticmethod
    def kill_pid_in(pid_file: Path) -> None:
        if pid_file.exists():
            with contextlib.suppress(ProcessLookupError):
                os.kill(int(pid_file.read_text()), signal.SIGKILL)

    @staticmethod
    def stop_process_group(leader: subprocess.Popen) -> None:
        with contextlib.suppress(ProcessLookupError):
            os.killpg(leader.pid, signal.SIGKILL)
        leader.wait()
        await_condition(
            lambda: not process_group_running(leader.pid),
            f"process group {leader.pid} survived SIGKILL",
        )

    def assert_lease_client_terminated(self, client: int) -> None:
        await_condition(
            lambda: "lease got SIGTERM" in self.events.read_text(),
            "the lease client never got SIGTERM",
        )
        await_condition(lambda: not process_running(client), f"lease client {client} survived")

    def test_terminating_a_broker_lease_stops_the_client_and_releases_its_leases(self) -> None:
        script, client = self.start_blocked_lease()
        script.send_signal(signal.SIGTERM)
        self.assertEqual(script.wait(timeout=LEASE_DEADLINE_SECONDS), 143)
        self.assertFalse(process_running(client), f"lease client {client} survived")
        self.assertIn("lease got SIGTERM", self.events.read_text())
        self.assertIn("release lease-1", self.events.read_text().splitlines())

    def test_a_killed_script_terminates_its_pending_lease_client(self) -> None:
        for forward in ("", "k3d-lab"):
            with self.subTest(port_forward=forward):
                script, client = self.start_blocked_lease(BAUKIT_QA_DEVICE_PORT_FORWARD=forward)
                script.kill()
                script.wait()
                self.assert_lease_client_terminated(client)
                (self.root / "lease-client.pid").unlink()

    def test_default_avd_config_is_untouched(self) -> None:
        config = self.prepare_sdk()
        original = (
            b"image.sysdir.1=system-images/android-36/google_apis/x86_64/\r\n"
            b"hw.device.name = pixel_6\r\nhw.ramSize = 1536\r\n"
            b"hw.keyboard=no\r\nhw.cpu.ncore=2"
        )
        config.write_bytes(original)
        for _ in range(2):
            self.run_script("android-sdk.sh")
            self.assertEqual(config.read_bytes(), original)
        self.assertEqual(self.events.read_text().splitlines(), ["list avd", "list avd"])

    def test_avd_overrides_replace_keys_with_whitespace_once(self) -> None:
        config = self.prepare_sdk()
        self.environment["BAUKIT_QA_AVD_CONFIG"] = (
            "hw.ramSize=4096\thw.keyboard=yes\nhw.cpu.ncore=4 hw.gpu.mode=swiftshader "
            "hw.ramSize=8192"
        )
        config.write_text(
            "image.sysdir.1=system-images/android-36/google_apis/x86_64/\n"
            "hw.device.name=pixel_6\n"
            "abi.type=x86_64\nhw.ramSize = 1024\n hw.ramSize=2048\n"
            "hw.keyboard = no\n\thw.keyboard\t= no\nhw.gpu.mode=auto\nhw.cpu.ncore = 1\n\thw.cpu.ncore\t= 2\n"
        )
        for _ in range(2):
            self.run_script("android-sdk.sh")
            self.assertEqual(
                config.read_text().splitlines(),
                [
                    "image.sysdir.1=system-images/android-36/google_apis/x86_64/",
                    "hw.device.name=pixel_6",
                    "abi.type=x86_64",
                    "hw.ramSize=8192",
                    "hw.keyboard=yes",
                    "hw.cpu.ncore=4",
                    "hw.gpu.mode=swiftshader",
                ],
            )
        self.assertEqual(self.events.read_text().splitlines(), ["list avd", "list avd"])

    def test_malformed_avd_overrides_fail_before_sdk_setup(self) -> None:
        for value in (
            "hw.ramSize",
            "=4096",
            "hw.ramSize=",
            "hw.ramSize==4096",
            "hw.ramSize=4096 bad/key=1",
        ):
            with self.subTest(value=value):
                result = subprocess.run(
                    ["bash", str(self.scripts / "android-sdk.sh")],
                    env={**self.environment, "BAUKIT_QA_AVD_CONFIG": value},
                    capture_output=True,
                    text=True,
                    check=False,
                    timeout=5,
                )
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn(
                    "BAUKIT_QA_AVD_CONFIG must be a whitespace-separated list of key=value entries",
                    result.stderr,
                )
                self.assertFalse(self.sdk.exists())

    def test_new_avd_uses_stock_pixel_6(self) -> None:
        config = self.prepare_sdk()
        self.run_script("android-sdk.sh")
        self.assertEqual(
            self.events.read_text().splitlines(),
            [
                "list avd",
                "create avd --force --name test-qa --package system-images;android-36;google_apis;x86_64 --device pixel_6",
            ],
        )
        self.assertIn("hw.ramSize=1536\nhw.keyboard=no\nhw.cpu.ncore=2\n", config.read_text())

    def test_legacy_avd_is_recreated_once(self) -> None:
        config = self.prepare_sdk()
        for device in ("pixel_7", "pixel_6"):
            with self.subTest(device=device):
                config.write_text(
                    "image.sysdir.1=system-images/android-36/google_apis/x86_64/\n"
                    f"hw.device.name = {device}\n"
                    "hw.ramSize = 4096\nhw.keyboard = yes\nhw.cpu.ncore = 4\n"
                )
                self.events.unlink(missing_ok=True)
                self.run_script("android-sdk.sh")
                self.assertEqual(
                    self.events.read_text().splitlines(),
                    [
                        "delete avd --name test-qa",
                        "list avd",
                        "create avd --force --name test-qa --package system-images;android-36;google_apis;x86_64 --device pixel_6",
                    ],
                )
                self.assertIn(
                    "hw.device.name=pixel_6\nhw.ramSize=1536\nhw.keyboard=no\nhw.cpu.ncore=2\n",
                    config.read_text(),
                )
                self.events.unlink()
                self.run_script("android-sdk.sh")
                self.assertEqual(self.events.read_text().splitlines(), ["list avd"])

    def test_opt_in_preserves_old_values_on_pixel_6(self) -> None:
        config = self.prepare_sdk()
        self.environment["BAUKIT_QA_AVD_CONFIG"] = "hw.ramSize=4096 hw.keyboard=yes hw.cpu.ncore=4"
        original = (
            "image.sysdir.1=system-images/android-36/google_apis/x86_64/\n"
            "hw.device.name=pixel_6\nhw.ramSize=4096\nhw.keyboard=yes\nhw.cpu.ncore=4\n"
        )
        config.write_text(original)
        self.run_script("android-sdk.sh")
        self.assertEqual(config.read_text(), original)
        self.assertEqual(self.events.read_text().splitlines(), ["list avd"])

    def test_sdk_uses_pinned_tools_even_when_latest_exists(self) -> None:
        tools = self.sdk / "cmdline-tools/16111833/bin"
        self.executable(tools / "sdkmanager", 'printf "pinned-sdk %s\\n" "$*" >> "$EVENTS"\n')
        self.executable(tools / "avdmanager", 'echo "Name: test-qa"\n')
        self.executable(self.sdk / "cmdline-tools/latest/bin/sdkmanager", "exit 99\n")
        self.run_script("android-sdk.sh")
        events = self.events.read_text().splitlines()
        self.assertEqual(
            events,
            [
                f"pinned-sdk --sdk_root={self.sdk} --licenses",
                f"pinned-sdk --sdk_root={self.sdk} platform-tools emulator platforms;android-36 "
                "build-tools;36.0.0 system-images;android-36;google_apis;x86_64",
            ],
        )

    def test_installed_packages_skip_sdkmanager(self) -> None:
        tools = self.sdk / "cmdline-tools/16111833/bin"
        self.executable(tools / "sdkmanager", 'printf "sdk %s\\n" "$*" >> "$EVENTS"\n')
        self.executable(tools / "avdmanager", 'echo "Name: test-qa"\n')
        installed = [
            "platform-tools",
            "emulator",
            "platforms/android-36",
            "build-tools/36.0.0",
        ]
        for directory in installed:
            (self.sdk / directory).mkdir(parents=True)
            (self.sdk / directory / "package.xml").write_text("<package/>")
        self.run_script("android-sdk.sh")
        self.assertEqual(
            self.events.read_text().splitlines(),
            [
                f"sdk --sdk_root={self.sdk} --licenses",
                f"sdk --sdk_root={self.sdk} system-images;android-36;google_apis;x86_64",
            ],
        )

        image = self.sdk / "system-images/android-36/google_apis/x86_64"
        image.mkdir(parents=True)
        (image / "package.xml").write_text("<package/>")
        self.events.unlink()
        self.run_script("android-sdk.sh")
        self.assertFalse(self.events.exists())

    def test_download_uses_the_host_platform_and_cpu(self) -> None:
        for system, machine, platform in (
            ("Linux", "x86_64", "linux"),
            ("Darwin", "x86_64", "mac_x86_64"),
            ("Darwin", "arm64", "mac_arm64"),
        ):
            with self.subTest(system=system, machine=machine):
                sdk = self.root / platform
                binaries = self.root / "bin"
                self.executable(
                    binaries / "uname",
                    f'if [[ "$1" == -s ]]; then echo {system}; else echo {machine}; fi\n',
                )
                self.executable(
                    binaries / "curl",
                    r"""
while [[ "$1" != --output ]]; do shift; done
zip=$2
printf '%s\n' "$3" > "$EVENTS"
touch "$zip"
""",
                )
                self.executable(
                    binaries / "unzip",
                    r"""
while [[ "$1" != -d ]]; do shift; done
tools="$2/cmdline-tools/bin"
mkdir -p "$tools"
printf '#!/bin/sh\nexit 0\n' > "$tools/sdkmanager"
printf '#!/bin/sh\necho "Name: test-qa"\n' > "$tools/avdmanager"
chmod +x "$tools/sdkmanager" "$tools/avdmanager"
""",
                )
                self.environment.update(
                    {
                        "PATH": str(binaries) + os.pathsep + os.environ["PATH"],
                        "ANDROID_HOME": str(sdk),
                        "ANDROID_SDK_ROOT": str(sdk),
                    }
                )
                self.run_script("android-sdk.sh")
                self.assertEqual(
                    self.events.read_text().strip(),
                    f"https://dl.google.com/android/repository/commandlinetools-{platform}-16111833_latest.zip",
                )
                self.assertTrue((sdk / "cmdline-tools/16111833/bin/sdkmanager").is_file())

    def test_release_build_sets_loopback_without_host_interface_discovery(self) -> None:
        bin_dir = self.root / "bin"
        self.executable(bin_dir / "corepack", 'printf "corepack %s\\n" "$*" >> "$EVENTS"\n')
        self.environment["PATH"] = str(bin_dir) + os.pathsep + self.environment["PATH"]
        self.environment["JAVA_TOOL_OPTIONS"] = "-Dqa.test=1"
        self.environment["BAUKIT_QA_APK_VARIANT"] = "release"
        self.executable(
            self.root / "mobile/node_modules/.bin/expo", 'printf "expo %s\\n" "$*" >> "$EVENTS"\n'
        )
        self.executable(
            self.root / "mobile/android/gradlew",
            r"""
printf 'gradle %s\n' "$*" >> "$EVENTS"
printf 'java-options %s\n' "$JAVA_TOOL_OPTIONS" >> "$EVENTS"
apk="$(dirname "$0")/app/build/outputs/apk/release/app-release.apk"
mkdir -p "$(dirname "$apk")"
touch "$apk"
""",
        )
        self.run_script("build-android.sh")
        self.assertEqual(
            self.events.read_text().splitlines(),
            [
                f"corepack pnpm --dir {self.root}/mobile install --frozen-lockfile",
                f"corepack pnpm --dir {self.root}/mobile run tokens",
                "expo prebuild --clean --platform android --no-install",
                "node scripts/check-data-protection.mjs android",
                f"gradle -p {self.root}/mobile/android --no-daemon --build-cache "
                f"--init-script {self.scripts}/build-cache.init.gradle "
                "-Dorg.gradle.jvmargs=-Xmx4096m -XX:MaxMetaspaceSize=1536m -XX:+UseParallelGC "
                "-XX:ActiveProcessorCount=2 -Pkotlin.compiler.execution.strategy=in-process "
                "--max-workers 2 -PreactNativeDevServerIp=127.0.0.1 "
                "-PreactNativeArchitectures=x86_64 assembleRelease",
                "java-options -Dqa.test=1 --enable-native-access=ALL-UNNAMED",
            ],
        )

    def test_a_release_build_never_reuses_the_bundle_of_an_earlier_build(self) -> None:
        self.fake_build_tools()
        self.environment["BAUKIT_QA_APK_VARIANT"] = "release"
        self.executable(
            self.root / "mobile/android/gradlew",
            r"""
app="$(dirname "$0")/app/build"
bundle="$app/generated/assets/react/release/index.android.bundle"
[[ -f "$bundle" ]] || { mkdir -p "$(dirname "$bundle")"; cp "$PACKAGE" "$bundle"; }
mkdir -p "$app/outputs/apk/release"
cp "$bundle" "$app/outputs/apk/release/app-release.apk"
""",
        )
        package = self.root / "mobile/node_modules/library/dist/index.js"
        package.parent.mkdir(parents=True)
        self.environment["PACKAGE"] = str(package)
        apk = self.root / "mobile/android/app/build/outputs/apk/release/app-release.apk"
        for text in ("first", "second"):
            package.write_text(text)
            self.run_script("build-android.sh")
            self.assertEqual(apk.read_text(), text)

    def test_builds_isolate_the_metro_cache_per_public_environment(self) -> None:
        self.fake_build_tools()
        self.executable(
            self.root / "mobile/android/gradlew",
            r"""
printf 'tmpdir %s\n' "$TMPDIR" >> "$EVENTS"
apk="$(dirname "$0")/app/build/outputs/apk/debug/app-debug.apk"
mkdir -p "$(dirname "$apk")"
touch "$apk"
""",
        )
        for port in ("18080", "18080", "18090"):
            self.environment["BAUKIT_QA_API_PORT"] = port
            self.run_script("build-android.sh")
        tmpdirs = [
            event.removeprefix("tmpdir ")
            for event in self.events.read_text().splitlines()
            if event.startswith("tmpdir ")
        ]
        self.assertEqual(tmpdirs[0], tmpdirs[1])
        self.assertNotEqual(tmpdirs[0], tmpdirs[2])
        for tmpdir in tmpdirs:
            self.assertTrue(tmpdir.startswith(f"{self.scripts.parent.parent}/.qa/metro-cache/"))

    def ios_build(self, workspace: str, **environment: str) -> str:
        bin_dir = self.root / "bin"
        self.executable(bin_dir / "uname", "echo Darwin\n")
        self.executable(bin_dir / "pod", "exit 0\n")
        self.executable(
            bin_dir / "xcodebuild",
            'printf "%s\\n" "$*" >> "$EVENTS"\n'
            "config=Debug\n"
            'derived="$PWD/ios-build"\n'
            "while [[ $# -gt 0 ]]; do\n"
            '  case "$1" in\n'
            '    -configuration) config="$2"; shift 2 ;;\n'
            '    -derivedDataPath) derived="$2"; shift 2 ;;\n'
            "    *) shift ;;\n"
            "  esac\n"
            "done\n"
            'app="$derived/Build/Products/${config}-iphonesimulator/App.app"\n'
            'mkdir -p "$app"\n'
            'touch "$app/main.jsbundle"\n',
        )
        self.executable(bin_dir / "corepack", "exit 0\n")
        self.environment["PATH"] = str(bin_dir) + os.pathsep + self.environment["PATH"]
        self.environment.update(environment)
        self.executable(
            self.root / "mobile/node_modules/.bin/expo",
            f'mkdir -p "$PWD/ios/{workspace}.xcworkspace"\n',
        )
        self.run_script("build-ios.sh")
        return next(event for event in self.events.read_text().splitlines() if "-scheme" in event)

    def test_ios_scheme_defaults_to_the_app_json_name_then_the_workspace(self) -> None:
        self.assertIn("-scheme FromWorkspace ", self.ios_build("FromWorkspace"))
        self.events.unlink()
        (self.root / "mobile/app.json").write_text('{"expo": {"name": "FromAppJson"}}')
        self.assertIn("-scheme FromAppJson ", self.ios_build("FromWorkspace"))
        self.events.unlink()
        self.assertIn(
            "-scheme Explicit ",
            self.ios_build("FromWorkspace", BAUKIT_QA_IOS_SCHEME="Explicit"),
        )

    def test_gate_build_compiles_debug_and_release_from_one_prebuild(self) -> None:
        bin_dir = self.root / "bin"
        self.executable(bin_dir / "corepack", 'printf "corepack %s\\n" "$*" >> "$EVENTS"\n')
        self.environment["PATH"] = str(bin_dir) + os.pathsep + self.environment["PATH"]
        self.environment["BAUKIT_QA_APK_VARIANT"] = "release"
        self.environment["BAUKIT_QA_ASSEMBLE_DEBUG"] = "1"
        self.environment["BAUKIT_QA_GRADLE_WORKERS"] = "3"
        self.executable(
            self.root / "mobile/node_modules/.bin/expo", 'printf "expo %s\\n" "$*" >> "$EVENTS"\n'
        )
        self.executable(
            self.root / "mobile/android/gradlew",
            r"""
printf 'gradle %s\n' "$*" >> "$EVENTS"
apk="$(dirname "$0")/app/build/outputs/apk/release/app-release.apk"
mkdir -p "$(dirname "$apk")"
touch "$apk"
""",
        )
        self.run_script("build-android.sh")
        events = self.events.read_text().splitlines()
        self.assertEqual(events.count("expo prebuild --clean --platform android --no-install"), 1)
        common = (
            f"gradle -p {self.root}/mobile/android --no-daemon --build-cache "
            f"--init-script {self.scripts}/build-cache.init.gradle "
            "-Dorg.gradle.jvmargs=-Xmx4096m -XX:MaxMetaspaceSize=1536m -XX:+UseParallelGC "
            "-XX:ActiveProcessorCount=3 -Pkotlin.compiler.execution.strategy=in-process "
            "--max-workers 3 -PreactNativeDevServerIp=127.0.0.1"
        )
        self.assertEqual(
            [event for event in events if event.startswith("gradle")],
            [
                f"{common} --stacktrace -PreactNativeArchitectures=x86_64 assembleDebug assembleRelease",
            ],
        )

    def test_native_jobs_cap_cmake_through_the_init_script(self) -> None:
        bin_dir = self.root / "bin"
        self.executable(bin_dir / "corepack", "exit 0\n")
        self.environment["PATH"] = str(bin_dir) + os.pathsep + self.environment["PATH"]
        self.environment["BAUKIT_QA_NATIVE_JOBS"] = "2"
        self.executable(self.root / "mobile/node_modules/.bin/expo", "exit 0\n")
        self.executable(
            self.root / "mobile/android/gradlew",
            r"""
printf 'gradle %s jobs=%s\n' "$*" "$BAUKIT_QA_NATIVE_JOBS" >> "$EVENTS"
apk="$(dirname "$0")/app/build/outputs/apk/debug/app-debug.apk"
mkdir -p "$(dirname "$apk")"
touch "$apk"
""",
        )
        self.run_script("build-android.sh")
        init_script = self.scripts / "native-jobs.init.gradle"
        self.assertIn(f"--init-script {init_script} ", self.events.read_text())
        self.assertIn("jobs=2", self.events.read_text())
        self.assertIn("-DCMAKE_JOB_POOLS=native=${nativeJobs}", init_script.read_text())

    def test_gradle_build_cache_is_shared_by_version_and_supports_override(self) -> None:
        self.fake_build_tools()
        package_json = self.root / "mobile/package.json"
        package_json.write_text('{"dependencies":{"react-native":"0.86.0","expo":"57.0.0"}}\n')
        self.executable(
            self.root / "mobile/android/gradlew",
            r"""
printf 'cache=%s\n' "$BAUKIT_QA_GRADLE_BUILD_CACHE" >> "$EVENTS"
apk="$(dirname "$0")/app/build/outputs/apk/debug/app-debug.apk"
mkdir -p "$(dirname "$apk")"
touch "$apk"
""",
        )
        self.run_script("build-android.sh")
        package_json.write_text('{"dependencies":{"react-native":"0.87.0","expo":"57.0.0"}}\n')
        self.run_script("build-android.sh")
        custom = self.root / "custom-gradle-cache"
        self.environment["BAUKIT_QA_GRADLE_BUILD_CACHE"] = str(custom)
        self.run_script("build-android.sh")
        caches = [
            line.removeprefix("cache=")
            for line in self.events.read_text().splitlines()
            if line.startswith("cache=")
        ]
        shared_prefix = f"{self.root}/xdg-cache/baukit/gradle-build-cache/"
        self.assertTrue(caches[0].startswith(shared_prefix), caches[0])
        self.assertTrue(caches[1].startswith(shared_prefix), caches[1])
        self.assertNotEqual(caches[0], caches[1])
        self.assertEqual(caches[2], str(custom))
        init_script = (self.scripts / "build-cache.init.gradle").read_text()
        self.assertIn("System.getenv('BAUKIT_QA_GRADLE_BUILD_CACHE')", init_script)
        self.assertIn("setDirectory(cacheDir)", init_script)

    def test_ccache_defaults_to_shared_xdg_cache_and_respects_opt_out(self) -> None:
        self.fake_build_tools()
        self.executable(self.root / "bin/ccache", "exit 0\n")
        self.executable(
            self.root / "mobile/android/gradlew",
            r"""
printf 'ccache=%s basedir=%s\n' "${CCACHE_DIR:-}" "${CCACHE_BASEDIR:-}" >> "$EVENTS"
apk="$(dirname "$0")/app/build/outputs/apk/debug/app-debug.apk"
mkdir -p "$(dirname "$apk")"
touch "$apk"
""",
        )
        self.run_script("build-android.sh")
        self.environment["BAUKIT_NO_CCACHE"] = "1"
        self.run_script("build-android.sh")
        lines = [
            line for line in self.events.read_text().splitlines() if line.startswith("ccache=")
        ]
        self.assertEqual(
            lines,
            [
                f"ccache={self.root}/xdg-cache/baukit/ccache basedir={self.root}",
                "ccache= basedir=",
            ],
        )

    def test_prebuild_is_skipped_when_native_inputs_hash_matches_and_invalidated_on_change(
        self,
    ) -> None:
        self.fake_build_tools()
        mobile = self.root / "mobile"
        (mobile / "package.json").write_text('{"name":"test","version":"1.0.0"}\n')
        (mobile / "app.config.ts").write_text("export default { name: 'test' };\n")
        (mobile / "plugins").mkdir(parents=True)
        (mobile / "plugins/custom.cjs").write_text("module.exports = (c) => c;\n")
        kotlin = mobile / "modules/custom/android/src/main/java/Custom.kt"
        kotlin.parent.mkdir(parents=True)
        kotlin.write_text("class Custom\n")

        self.run_script("build-android.sh")
        stamp = mobile / "android/.baukit-prebuild.sha256"
        self.assertTrue(stamp.is_file())
        first_hash = stamp.read_text().strip()
        self.assertEqual(len(first_hash), 64)
        self.assertEqual(
            self.events.read_text()
            .splitlines()
            .count("expo prebuild --clean --platform android --no-install"),
            1,
        )

        gradle_output = mobile / "modules/custom/android/build/classes/Custom.class"
        gradle_output.parent.mkdir(parents=True)
        gradle_output.write_text("compiled\n")
        self.events.unlink()
        self.run_script("build-android.sh")
        self.assertNotIn("expo prebuild", self.events.read_text())

        kotlin.write_text("class Custom { val changed = true }\n")
        self.events.unlink()
        self.run_script("build-android.sh")
        self.assertIn(
            "expo prebuild --clean --platform android --no-install", self.events.read_text()
        )
        module_hash = stamp.read_text().strip()
        self.assertNotEqual(module_hash, first_hash)

        (mobile / "plugins/custom.cjs").write_text("module.exports = (c) => ({ ...c });\n")
        self.events.unlink()
        self.run_script("build-android.sh")
        self.assertIn(
            "expo prebuild --clean --platform android --no-install", self.events.read_text()
        )
        self.assertNotIn(stamp.read_text().strip(), (first_hash, module_hash))

        self.events.unlink()
        self.environment["BAUKIT_FORCE_PREBUILD"] = "1"
        self.run_script("build-android.sh")
        self.assertIn(
            "expo prebuild --clean --platform android --no-install", self.events.read_text()
        )
        self.environment.pop("BAUKIT_FORCE_PREBUILD")

        self.events.unlink()
        gradlew = mobile / "android/gradlew"
        gradlew_body = gradlew.read_text()
        gradlew.unlink()
        self.executable(
            mobile / "node_modules/.bin/expo",
            'printf "expo %s\\n" "$*" >> "$EVENTS"\n'
            f'if [[ "$1" == prebuild ]]; then\n'
            f'  mkdir -p "{mobile}/android"\n'
            f"  cat <<'GW' > \"{gradlew}\"\n{gradlew_body}\nGW\n"
            f'  chmod +x "{gradlew}"\n'
            f"fi\n",
        )
        self.run_script("build-android.sh")
        self.assertIn(
            "expo prebuild --clean --platform android --no-install", self.events.read_text()
        )

    def test_invalid_apk_variant_exits_2_before_prebuild(self) -> None:
        self.fake_build_tools()
        result = subprocess.run(
            ["bash", str(self.scripts / "build-android.sh")],
            env={**self.environment, "BAUKIT_QA_APK_VARIANT": "staging"},
            capture_output=True,
            text=True,
            check=False,
            timeout=SCRIPT_DEADLINE_SECONDS,
        )
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("qa_apk_variant must be release or debug", result.stderr)
        self.assertFalse(self.events.exists())

    def test_default_arch_is_x86_64_for_debug_and_arm64_for_release_with_override(self) -> None:
        self.fake_build_tools()
        self.environment.pop("BAUKIT_QA_ANDROID_ARCHITECTURE", None)
        self.run_script("build-android.sh")
        self.assertIn("-PreactNativeArchitectures=x86_64 assembleDebug", self.events.read_text())

        self.events.unlink()
        self.environment["BAUKIT_QA_APK_VARIANT"] = "release"
        self.run_script("build-android.sh")
        self.assertIn(
            "-PreactNativeArchitectures=arm64-v8a assembleRelease", self.events.read_text()
        )

        self.events.unlink()
        self.environment["BAUKIT_ANDROID_ARCH"] = "x86_64,arm64-v8a"
        self.run_script("build-android.sh")
        self.assertIn(
            "-PreactNativeArchitectures=x86_64,arm64-v8a assembleRelease",
            self.events.read_text(),
        )

    def test_an_app_with_the_dev_client_builds_a_release_apk_for_the_emulator(self) -> None:
        self.fake_build_tools()
        self.environment.pop("BAUKIT_QA_ANDROID_ARCHITECTURE", None)
        for field in ("dependencies", "devDependencies"):
            with self.subTest(field=field):
                self.events.unlink(missing_ok=True)
                self.write_package_json({field: {"expo-dev-client": "1.0.0"}})
                self.run_script("build-android.sh")
                self.assertIn(
                    "-PreactNativeArchitectures=x86_64 assembleRelease", self.events.read_text()
                )

        for variant, built in (
            ("debug", "=x86_64 assembleDebug"),
            ("release", "=arm64-v8a assembleRelease"),
        ):
            with self.subTest(variant=variant):
                self.events.unlink()
                self.environment["BAUKIT_QA_APK_VARIANT"] = variant
                self.run_script("build-android.sh")
                self.assertIn(built, self.events.read_text())

    def write_package_json(self, manifest: dict[str, dict[str, str]]) -> None:
        (self.root / "mobile/package.json").write_text(json.dumps(manifest))

    def test_build_cache_init_excludes_local_checkout_paths_and_wires_ccache(self) -> None:
        init_script = (self.scripts / "build-cache.init.gradle").read_text()
        self.assertNotIn("remote?.enabled", init_script)
        self.assertIn(
            "doNotCacheIf('the output holds absolute paths of the checkout')", init_script
        )
        self.assertIn("BAUKIT_NO_CCACHE", init_script)
        self.assertIn("-DCMAKE_C_COMPILER_LAUNCHER=ccache", init_script)
        self.assertIn("-DCMAKE_CXX_COMPILER_LAUNCHER=ccache", init_script)

    def fake_build_tools(self) -> None:
        bin_dir = self.root / "bin"
        self.executable(bin_dir / "corepack", 'printf "corepack %s\\n" "$*" >> "$EVENTS"\n')
        self.environment["PATH"] = str(bin_dir) + os.pathsep + self.environment["PATH"]
        self.executable(
            self.root / "mobile/node_modules/.bin/expo", 'printf "expo %s\\n" "$*" >> "$EVENTS"\n'
        )
        self.executable(
            self.root / "mobile/android/gradlew",
            r"""
printf 'gradle %s api=%s\n' "$*" "$EXPO_PUBLIC_API_URL" >> "$EVENTS"
for variant in debug release; do
  apk="$(dirname "$0")/app/build/outputs/apk/$variant/app-$variant.apk"
  mkdir -p "$(dirname "$apk")"
  touch "$apk"
done
""",
        )

    def test_failed_data_protection_check_stops_the_build_before_gradle(self) -> None:
        self.fake_build_tools()
        self.executable(
            self.root / "node-bin/node", 'printf "node %s\\n" "$*" >> "$EVENTS"\nexit 9\n'
        )
        result = subprocess.run(
            ["bash", str(self.scripts / "build-android.sh")],
            env=self.environment,
            capture_output=True,
            text=True,
            check=False,
            timeout=SCRIPT_DEADLINE_SECONDS,
        )
        self.assertEqual(result.returncode, 9, result.stdout + result.stderr)
        self.assertEqual(
            self.events.read_text().splitlines()[-1],
            "node scripts/check-data-protection.mjs android",
        )

    def test_build_hooks_extend_environment_dependencies_and_gradle(self) -> None:
        self.fake_build_tools()
        (self.scripts / "local.sh").write_text(
            "api_port=8280\n"
            "qa_gradle_args=(-PreactNativeDevServerPort=8099)\n"
            'qa_build_env() { echo "hook env $EXPO_PUBLIC_API_URL" >> "$EVENTS"; }\n'
            'qa_install_dependencies() { echo "hook install" >> "$EVENTS"; }\n'
        )
        self.run_script("build-android.sh")
        events = self.events.read_text().splitlines()
        self.assertEqual(events[:2], ["hook env http://localhost:8280", "hook install"])
        self.assertFalse(any("install --frozen-lockfile" in event for event in events))
        gradle = next(event for event in events if event.startswith("gradle"))
        self.assertIn("-PreactNativeDevServerPort=8099", gradle)
        self.assertTrue(gradle.endswith("api=http://localhost:8280"))

    def test_a_build_inside_a_gate_step_never_installs(self) -> None:
        self.fake_build_tools()
        self.environment["BAUKIT_GATE_STEP"] = "android-build"
        self.run_script("build-android.sh")
        events = self.events.read_text()
        self.assertNotIn(" install ", events)
        self.assertIn("assembleDebug", events)

    def test_a_build_inside_a_gate_step_fails_without_the_install_step(self) -> None:
        self.fake_build_tools()
        self.executable(
            self.root / "bin/corepack",
            """
printf 'corepack %s\n' "$*" >> "$EVENTS"
[[ "$*" != *" exec "* || "$pnpm_config_verify_deps_before_run" != error ]]
""",
        )
        self.environment["BAUKIT_GATE_STEP"] = "android-build"
        result = subprocess.run(
            ["bash", str(self.scripts / "build-android.sh")],
            env=self.environment,
            capture_output=True,
            text=True,
            check=False,
            timeout=SCRIPT_DEADLINE_SECONDS,
        )
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("gate step android-build does not install", result.stderr)
        self.assertIn("--step mobile-install", result.stderr)
        self.assertEqual(self.events.read_text().count("corepack "), 1)
        self.assertNotIn("gradle ", self.events.read_text())

    def test_a_build_inside_a_gate_step_names_a_deleted_package(self) -> None:
        node = shutil.which("node")
        assert node is not None
        self.fake_build_tools()
        mobile = self.root / "mobile"
        self.executable(
            self.root / "bin/corepack",
            f"""
printf 'corepack %s\n' "$*" >> "$EVENTS"
[[ "$4 $5" == "exec node" ]] || exit 0
shift 5
cd {shlex.quote(str(mobile))} && exec {shlex.quote(node)} "$@"
""",
        )
        (mobile / "package.json").write_text(
            '{"dependencies": {"kept": "1"}, "devDependencies": {"@scope/deleted": "1"}}'
        )
        kept = mobile / "node_modules/kept"
        kept.mkdir(parents=True)
        (kept / "package.json").write_text("{}")
        self.environment["BAUKIT_GATE_STEP"] = "android-build"
        result = subprocess.run(
            ["bash", str(self.scripts / "build-android.sh")],
            env=self.environment,
            capture_output=True,
            text=True,
            check=False,
            timeout=SCRIPT_DEADLINE_SECONDS,
        )
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("mobile/node_modules lacks @scope/deleted.", result.stderr)

    def test_an_install_waits_until_another_build_of_the_checkout_ends(self) -> None:
        self.fake_build_tools()
        lock = self.root / "mobile/.qa/native-build.lock"
        lock.parent.mkdir(parents=True, exist_ok=True)
        output = self.root / "build.log"
        with lock.open("a") as other_build, output.open("w") as log:
            fcntl.flock(other_build, fcntl.LOCK_EX)
            build = subprocess.Popen(
                ["bash", str(self.scripts / "build-android.sh")],
                env=self.environment,
                stdout=log,
                stderr=subprocess.STDOUT,
            )
            self.addCleanup(build.wait)
            self.addCleanup(build.kill)
            await_condition(lambda: "waiting for" in output.read_text(), "the build did not wait")
            events = self.events.read_text() if self.events.exists() else ""
            self.assertNotIn("corepack", events)
        self.assertEqual(build.wait(LEASE_DEADLINE_SECONDS), 0, output.read_text())
        self.assertIn("install --frozen-lockfile", self.events.read_text())

    def test_build_runs_from_the_mobile_directory_and_exports_the_local_issuer(self) -> None:
        self.fake_build_tools()
        self.executable(
            self.root / "mobile/android/gradlew",
            r"""
printf 'cwd %s\n' "$PWD" >> "$EVENTS"
printf 'issuer %s\n' "${EXPO_PUBLIC_OIDC_ISSUER:-}${EXPO_PUBLIC_LOCAL_OIDC_ISSUER:-}" >> "$EVENTS"
apk="$(dirname "$0")/app/build/outputs/apk/debug/app-debug.apk"
mkdir -p "$(dirname "$apk")"
touch "$apk"
""",
        )
        self.environment["BAUKIT_QA_KEYCLOAK_PORT"] = "18099"
        subprocess.run(
            ["bash", str(self.scripts / "build-android.sh")],
            cwd=self.root,
            env=self.environment,
            capture_output=True,
            text=True,
            check=True,
            timeout=SCRIPT_DEADLINE_SECONDS,
        )
        events = self.events.read_text().splitlines()
        self.assertIn(f"cwd {(self.root / 'mobile').resolve()}", events)
        issuer = "http://localhost:18099/realms/{{ context.app_name }}" if AUTH_ENABLED else ""
        self.assertIn(f"issuer {issuer}", events)
        if AUTH_ENABLED and not AUTH_OIDC:
            self.assertEqual(
                (self.scripts / "build-android.sh")
                .read_text()
                .count("EXPO_PUBLIC_LOCAL_OIDC_ISSUER"),
                2,
            )

    def test_gradle_output_is_teed_to_the_opt_in_log(self) -> None:
        self.fake_build_tools()
        log = self.root / "logs/android-build.log"
        self.environment["BAUKIT_QA_GRADLE_LOG"] = str(log)
        self.executable(
            self.root / "mobile/android/gradlew",
            r"""
echo "gradle output"
apk="$(dirname "$0")/app/build/outputs/apk/debug/app-debug.apk"
mkdir -p "$(dirname "$apk")"
touch "$apk"
""",
        )
        self.run_script("build-android.sh")
        self.assertEqual(log.read_text(), "gradle output\n")

    def test_debug_variant_embeds_the_js_bundle_and_builds_only_debug(self) -> None:
        self.fake_build_tools()
        self.executable(
            self.root / "mobile/android/gradlew",
            r"""
printf 'gradle %s\n' "$*" >> "$EVENTS"
apk="$(dirname "$0")/app/build/outputs/apk/debug/app-debug.apk"
mkdir -p "$(dirname "$apk")"
touch "$apk"
""",
        )
        self.run_script("build-android.sh")
        events = self.events.read_text().splitlines()
        bundle = next(event for event in events if event.startswith("expo export:embed"))
        self.assertIn("--entry-file node_modules/expo-router/entry.js", bundle)
        self.assertIn("--dev false --minify false", bundle)
        self.assertIn(
            f"--bundle-output {self.root}/mobile/android/app/src/main/assets/index.android.bundle",
            bundle,
        )
        gradle = [event for event in events if event.startswith("gradle")]
        self.assertEqual(len(gradle), 1)
        self.assertTrue(gradle[0].endswith("assembleDebug"))
        check = (
            "node scripts/check-js-bundle.mjs "
            f"{self.root}/mobile/android/app/src/main/assets/index.android.bundle"
        )
        self.assertLess(events.index(bundle), events.index(check))
        self.assertLess(events.index(check), events.index(gradle[0]))

    def test_unit_tests_of_modules_run_without_a_bundle_or_an_app(self) -> None:
        self.fake_build_tools()
        self.environment["BAUKIT_QA_UNIT_TEST_MODULES"] = "modules/guard modules/clock"
        self.executable(
            self.root / "mobile/android/gradlew",
            'printf "gradle %s for %s\\n" "$*" "$BAUKIT_QA_UNIT_TEST_MODULES" >> "$EVENTS"\n',
        )
        self.run_script("build-android.sh")
        events = self.events.read_text().splitlines()
        self.assertEqual([event for event in events if "export:embed" in event], [])
        gradle = [event for event in events if event.startswith("gradle")]
        self.assertEqual(len(gradle), 1)
        self.assertIn(f"--init-script {self.scripts}/module-tests.init.gradle", gradle[0])
        self.assertTrue(gradle[0].endswith(":testLocalModules for modules/guard modules/clock"))

    def test_a_changed_module_test_keeps_the_generated_android_project(self) -> None:
        self.fake_build_tools()
        module = self.root / "mobile/modules/guard/android/src"
        for source, prebuilds in (("test/GuardTest.kt", 1), ("main/Guard.kt", 2)):
            with self.subTest(source=source):
                self.run_script("build-android.sh")
                (module / source).parent.mkdir(parents=True, exist_ok=True)
                (module / source).write_text("changed")
                self.run_script("build-android.sh")
                events = self.events.read_text().splitlines()
                self.assertEqual(
                    sum(event.startswith("expo prebuild") for event in events), prebuilds
                )

    def test_debug_build_stops_when_hermes_would_break_the_bundle(self) -> None:
        self.fake_build_tools()
        self.executable(
            self.root / "node-bin/node",
            '[[ "$1" != scripts/check-js-bundle.mjs ]] || exit 1\n',
        )
        self.executable(
            self.root / "mobile/android/gradlew", 'printf "gradle %s\\n" "$*" >> "$EVENTS"\n'
        )
        result = subprocess.run(
            ["bash", str(self.scripts / "build-android.sh")],
            env=self.environment,
            capture_output=True,
            text=True,
            check=False,
            timeout=SCRIPT_DEADLINE_SECONDS,
        )
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertNotIn("gradle", self.events.read_text())

    def test_build_uses_the_environment_port_without_hooks(self) -> None:
        self.fake_build_tools()
        self.environment["BAUKIT_QA_API_PORT"] = "8281"
        self.run_script("build-android.sh")
        self.assertIn("api=http://localhost:8281", self.events.read_text())

    def test_sdk_platform_and_build_tools_are_set_independently(self) -> None:
        tools = self.sdk / "cmdline-tools/16111833/bin"
        self.executable(tools / "sdkmanager", 'printf "sdk %s\\n" "$*" >> "$EVENTS"\n')
        self.executable(tools / "avdmanager", 'echo "Name: test-qa"\n')
        self.environment["BAUKIT_QA_ANDROID_PLATFORM"] = "37.2"
        self.environment["BAUKIT_QA_ANDROID_BUILD_TOOLS"] = "37.0.0"
        self.run_script("android-sdk.sh")
        self.assertIn(
            "platforms;android-37.2 build-tools;37.0.0 system-images;android-36;google_apis;x86_64",
            self.events.read_text(),
        )

    def test_android_java_reports_usage_and_preserves_command_failure(self) -> None:
        for arguments, expected_status in (([], 2), (["bash", "-c", "exit 17"], 17)):
            with self.subTest(arguments=arguments):
                result = subprocess.run(
                    ["bash", str(self.scripts.parent / "android-java.sh"), *arguments],
                    env=self.environment,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(result.returncode, expected_status, result.stdout + result.stderr)

    def test_avd_is_recreated_when_api_tag_or_architecture_changes(self) -> None:
        config = self.prepare_sdk()
        for old_image in (
            "system-images/android-35/google_apis/x86_64/",
            "system-images/android-36/google_apis_playstore/x86_64/",
            "system-images/android-36/google_apis/arm64-v8a/",
        ):
            with self.subTest(old_image=old_image):
                config.write_text(f"image.sysdir.1 = {old_image}\nhw.device.name=pixel_6\n")
                self.events.unlink(missing_ok=True)
                self.run_script("android-sdk.sh")
                self.assertIn("delete avd --name test-qa", self.events.read_text())
                self.assertIn("create avd", self.events.read_text())
                self.assertIn(
                    "image.sysdir.1=system-images/android-36/google_apis/x86_64/",
                    config.read_text(),
                )
                self.events.unlink()
                self.run_script("android-sdk.sh")
                self.assertNotIn("delete avd", self.events.read_text())
                self.assertNotIn("create avd", self.events.read_text())
        self.environment["BAUKIT_QA_ANDROID_IMAGE_TAG"] = "google_apis_playstore"
        self.run_script("android-sdk.sh")
        self.assertIn(
            "image.sysdir.1=system-images/android-36/google_apis_playstore/x86_64/",
            config.read_text(),
        )

    def test_hanging_adb_commands_and_boot_probes_are_bounded(self) -> None:
        adb = self.sdk / "platform-tools/adb"
        self.executable(adb, "exec sleep 60\n")
        self.environment["BAUKIT_QA_ADB_TIMEOUT_SECONDS"] = "0.2"
        self.environment["BAUKIT_QA_BOOT_TIMEOUT_SECONDS"] = "0.5"
        for arguments in ([str(adb), "devices"], ["--wait-for-boot", str(adb), "emulator-5556"]):
            with self.subTest(arguments=arguments):
                started = time.monotonic()
                result = subprocess.run(
                    ["python3", str(self.scripts / "android-adb.py"), *arguments],
                    env=self.environment,
                    capture_output=True,
                    text=True,
                    timeout=5,
                    check=False,
                )
                self.assertEqual(result.returncode, 124, result.stdout + result.stderr)
                self.assertIn("timed out", result.stderr)
                if arguments[-1] == "devices":
                    self.assertIn(" ".join(arguments), result.stderr)
                self.assertLess(time.monotonic() - started, 5)

    def health_probe(self, report: Path | None = None) -> subprocess.CompletedProcess[str]:
        arguments = [
            "python3",
            str(self.scripts / "android-adb.py"),
            "--check-health",
            str(self.sdk / "platform-tools/adb"),
            "emulator-5556",
        ]
        if report is not None:
            arguments.append(str(report))
        return subprocess.run(
            arguments,
            env=self.environment,
            capture_output=True,
            text=True,
            check=False,
            timeout=5,
        )

    def test_health_probe_appends_triggering_events_and_matching_anr_summary(self) -> None:
        self.executable(
            self.sdk / "platform-tools/adb",
            r"""
case "$*" in
  *logcat*)
    printf 'am_anr: [0,123,com.android.systemui,1,first reason]\nam_crash: [0,456,com.android.inputmethod.latin,1,second reason]\n' ;;
  *'dumpsys activity lastanr')
    printf 'ANR time: 2026-10-09 12:00:00\nPID: 123\nReason: executing service com.android.systemui/.SystemUIService\nErrorId: 1234\nFrozen: false\nprivate stack frame\n' ;;
esac
""",
        )
        report = self.root / "mobile/.qa/android-health.log"
        first = self.health_probe(report)
        self.assertEqual(first.returncode, 1, first.stderr)
        evidence = report.read_text()
        self.assertRegex(evidence, r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z emulator-5556 status=1\n")
        for line in (
            "am_anr: [0,123,com.android.systemui,1,first reason]",
            "am_crash: [0,456,com.android.inputmethod.latin,1,second reason]",
            "ANR time: 2026-10-09 12:00:00",
            "PID: 123",
            "Reason: executing service com.android.systemui/.SystemUIService",
            "ErrorId: 1234",
            "Frozen: false",
        ):
            self.assertIn(line, first.stderr)
            self.assertIn(line, evidence)
        self.assertNotIn("private stack frame", evidence)
        second = self.health_probe(report)
        self.assertEqual(second.returncode, 1, second.stderr)
        self.assertTrue(report.read_text().startswith(evidence))
        self.assertEqual(report.read_text().count("emulator-5556 status=1"), 2)

    def test_health_probe_rejects_anr_details_for_another_package(self) -> None:
        self.executable(
            self.sdk / "platform-tools/adb",
            r"""
case "$*" in
  *logcat*) echo 'am_anr: [0,123,com.android.systemui,1,reason]' ;;
  *'dumpsys activity lastanr')
    printf 'ANR in com.android.systemui.extra\nPID: 456\nReason: unrelated ANR\nstack: com.android.systemui\n' ;;
esac
""",
        )
        report = self.root / "mobile/.qa/android-health.log"
        result = self.health_probe(report)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn(
            "qa: logcat am_anr shows the ANR above; dumpsys lastanr has no record of it",
            result.stderr,
        )
        self.assertNotIn("PID: 456", result.stderr)
        self.assertNotIn("com.android.systemui.extra", report.read_text())

    def test_health_probe_retains_evidence_when_anr_diagnostics_fail_or_time_out(self) -> None:
        self.environment["BAUKIT_QA_ADB_TIMEOUT_SECONDS"] = "0.2"
        report = self.root / "mobile/.qa/android-health.log"
        for command, message in (
            ("exit 7", "Android ANR diagnostics failed: exit 7"),
            ("exec sleep 60", "Android ANR diagnostics timed out"),
        ):
            with self.subTest(command=command):
                self.executable(
                    self.sdk / "platform-tools/adb",
                    f"""
case "$*" in
  *logcat*) echo 'am_anr: [0,123,com.android.systemui,1,reason]' ;;
  *'dumpsys activity lastanr') {command} ;;
esac
""",
                )
                result = self.health_probe(report)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn("am_anr: [0,123,com.android.systemui,1,reason]", result.stderr)
                self.assertIn(message, result.stderr)
                self.assertIn(message, report.read_text())

    def test_manual_health_probe_without_report_retains_event(self) -> None:
        self.executable(
            self.sdk / "platform-tools/adb",
            r"""
if [[ "$*" == *logcat* ]]; then
  echo 'am_crash: [0,123,com.android.systemui,1,reason]'
else
  exit 99
fi
""",
        )
        result = self.health_probe()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("am_crash: [0,123,com.android.systemui,1,reason]", result.stderr)
        self.assertFalse((self.root / "mobile/.qa").exists())

    def test_probe_timeouts_reject_nonpositive_or_nonfinite_values(self) -> None:
        adb = self.sdk / "platform-tools/adb"
        self.executable(adb, 'echo called >> "$EVENTS"\n')
        for setting in ("BAUKIT_QA_ADB_TIMEOUT_SECONDS", "BAUKIT_QA_BOOT_TIMEOUT_SECONDS"):
            for value in ("0", "-1", "nan", "inf"):
                with self.subTest(setting=setting, value=value):
                    result = subprocess.run(
                        [
                            "python3",
                            str(self.scripts / "android-adb.py"),
                            "--wait-for-boot",
                            str(adb),
                            "emulator-5556",
                        ],
                        env={**self.environment, setting: value},
                        capture_output=True,
                        text=True,
                        timeout=5,
                        check=False,
                    )
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(f"{setting} must be a positive finite number", result.stderr)
                    self.assertFalse(self.events.exists())

    def booting_fixture(self, local_hooks: str = "") -> Path:
        emulator_args = self.root / "emulator-args"
        self.environment["EMULATOR_ARGS"] = str(emulator_args)
        self.base_avd()
        self.executable(
            self.sdk / "platform-tools/adb",
            r"""
printf '%s\n' "$*" >> "$EVENTS"
if [[ "$*" == devices ]]; then printf 'List of devices attached\n'; fi
if [[ "$*" == *'getprop sys.boot_completed' && -f "$EMULATOR_ARGS" ]]; then echo 1; fi
if [[ "$*" == *'pidof com.android.systemui' ]]; then echo 321; fi
if [[ "$*" == *'dumpsys window displays' ]]; then echo '  mCurrentFocus=Window{1 u0 launcher}'; fi
if [[ "$*" == *'.keyguard.KeyguardService' ]]; then echo 'SERVICE com.android.systemui/.keyguard.KeyguardService 1 pid=321'; fi
if [[ "$*" == *'cat /proc/stat' ]]; then printf 'cpu  10 0 10 80 0 0 0 0 0 0\ncpu0 10 0 10 80 0 0 0 0 0 0\n'; fi
if [[ "$*" == *'emu avd snapshot save '* ]]; then
  avd=test-qa; [[ "$2" == emulator-5556 ]] || avd=test-qa-1
  mkdir -p "$ANDROID_AVD_HOME/$avd.avd/snapshots/${@: -1}"
  echo OK
fi
if [[ "$*" == *'ip -4 route get 10.0.2.2' ]]; then echo '10.0.2.2 dev wlan0 src 10.0.2.16 uid 0'; fi
""",
        )
        self.environment["BAUKIT_QA_POLL_SECONDS"] = "0"
        self.executable(
            self.sdk / "emulator/emulator",
            '{ flock 9; printf "%s\\n" "$@" -- >> "$EMULATOR_ARGS"; } 9>"$EMULATOR_ARGS.lock"\n',
        )
        self.executable(self.scripts / "services.sh", "exit 0\n")
        (self.scripts / "local.sh").write_text(
            "qa_emulator_args=(-accel off)\nqa_reverse_ports=(18015)\n" + local_hooks
        )
        apk = self.root / "mobile/android/app/build/outputs/apk/debug/app-debug.apk"
        apk.parent.mkdir(parents=True)
        apk.touch()
        return emulator_args

    def boot_log(self) -> str:
        result = subprocess.run(
            ["bash", str(self.scripts / "android-env.sh"), "boot"],
            env=self.environment,
            capture_output=True,
            text=True,
            check=False,
            timeout=SCRIPT_DEADLINE_SECONDS,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result.stdout

    def launched_avds(self, emulator_args: Path) -> list[str]:
        launches = emulator_args.read_text().split("--\n")[:-1]
        return sorted({launch.splitlines()[1] for launch in launches})

    def test_second_emulator_starts_only_with_spare_capacity(self) -> None:
        emulator_args = self.booting_fixture()
        output = self.boot_log()
        self.assertIn("host has spare capacity; starting 2 emulators", output)
        self.assertEqual(self.launched_avds(emulator_args), ["test-qa", "test-qa-1"])

        write_proc(self.root / "proc", f"{os.cpu_count() or 1}.00 1/100")
        emulator_args.unlink()
        output = self.boot_log()
        self.assertIn(
            "host has no spare capacity (load 1.00 per core); starting 1 emulator", output
        )
        self.assertEqual(self.launched_avds(emulator_args), ["test-qa"])
        serials = (self.root / "mobile/.qa/android-serial").read_text().split()
        self.assertEqual(serials, ["emulator-5556"])

    def test_gate_grant_starts_every_emulator_on_a_busy_host(self) -> None:
        emulator_args = self.booting_fixture()
        write_proc(self.root / "proc", f"{os.cpu_count() or 1}.00 1/100")
        self.environment["BAUKIT_QA_ANDROID_MAX_LOAD_PER_CORE"] = "0.1"
        self.environment["BAUKIT_QA_ANDROID_LOAD_WAIT_SECONDS"] = "0"
        self.environment["BAUKIT_GATE_EMULATOR_CORES_GRANTED"] = "4"
        output = self.boot_log()
        self.assertIn("qa: the gate granted 4 cores for emulators; starting 2", output)
        self.assertNotIn("spare capacity", output)
        self.assertEqual(self.launched_avds(emulator_args), ["test-qa", "test-qa-1"])

    def test_gate_grant_caps_emulators_at_the_granted_cores(self) -> None:
        emulator_args = self.booting_fixture()
        self.environment["BAUKIT_GATE_EMULATOR_CORES_GRANTED"] = "3"
        output = self.boot_log()
        self.assertIn("qa: the gate granted 3 cores for emulators; starting 1", output)
        self.assertEqual(self.launched_avds(emulator_args), ["test-qa"])

    def test_declared_shards_keep_every_emulator_on_a_busy_host(self) -> None:
        emulator_args = self.booting_fixture("qa_maestro_shards=(a.yaml b.yaml)\n")
        write_proc(self.root / "proc", "1.00 1/100", available_kib=100)
        output = self.boot_log()
        self.assertIn("starting 2 emulators because qa_maestro_shards needs one per shard", output)
        self.assertEqual(self.launched_avds(emulator_args), ["test-qa", "test-qa-1"])

    def saved_snapshot(self) -> str:
        saves = re.findall(r"emu avd snapshot save (baukit-clean-\w+)", self.events.read_text())
        self.assertEqual(len(saves), 1)
        return saves[0]

    def test_android_setup_is_idempotent_and_prepares_oidc_browser(self) -> None:
        emulator_args = self.booting_fixture()
        for headless, wifi in (("0", "1"), ("1", "1"), ("1", "0")):
            self.environment["BAUKIT_QA_HEADLESS"] = headless
            self.environment["BAUKIT_QA_ANDROID_WIFI"] = wifi
            self.events.unlink(missing_ok=True)
            emulator_args.unlink(missing_ok=True)
            for avd in ("test-qa", "test-qa-1"):
                shutil.rmtree(self.avds / f"{avd}.avd/snapshots", ignore_errors=True)
                for marker in self.avds.glob(f"{avd}.avd/baukit-clean-*.ready"):
                    marker.unlink()
            self.run_script("android-env.sh")
            features = "-Vulkan,-WiFiPacketStream" if wifi == "1" else "-Vulkan"
            snapshot = self.saved_snapshot()
            expected_args = [
                "-avd",
                "test-qa",
                "-port",
                "5556",
                "-no-snapshot-save",
                "-no-audio",
                "-no-boot-anim",
                "-no-metrics",
                "-skip-adb-auth",
                "-camera-back",
                "none",
                "-camera-front",
                "none",
                "-memory",
                "2048",
                "-cores",
                "2",
                "-gpu",
                "swiftshader_indirect",
                "-feature",
                features,
                "-accel",
                "off",
            ]
            window = ["-no-window"] if headless == "1" else []
            seeded = [*expected_args[4:], "-snapshot", snapshot, *window]
            expected_args.extend(["-no-snapshot-load", *window])
            *launches, rest = emulator_args.read_text().split("--\n")
            self.assertEqual(rest, "")
            self.assertEqual(
                sorted(launch.splitlines() for launch in launches),
                sorted(
                    [
                        expected_args,
                        ["-avd", "test-qa", "-port", "5556", *seeded],
                        ["-avd", "test-qa-1", "-port", "5558", *seeded],
                    ]
                ),
            )
            events = self.events.read_text().splitlines()
            activity = "dev.baukit.{{ context.app_crate }}/.MainActivity"
            command = f"-s emulator-5556 shell am start -n {activity} -W"
            self.assertEqual(events.count(command), 1)
            launch = events.index(command)
            self.assertEqual(events.count("-s emulator-5556 reverse tcp:18015 tcp:18015"), 1)
            self.assertFalse(any("monkey" in event for event in events))
            self.assertEqual(events.count(f"-s emulator-5556 emu avd snapshot save {snapshot}"), 1)
            self.assertNotIn(f"-s emulator-5558 emu avd snapshot save {snapshot}", events)
            if wifi == "0":
                self.assertFalse(
                    any("svc wifi" in event or "route get" in event for event in events)
                )
            for serial in ("emulator-5556", "emulator-5558") if wifi == "1" else ():
                enable = events.index(f"-s {serial} shell svc wifi enable")
                self.assertLess(
                    events.index(f"-s {serial} shell cmd connectivity airplane-mode disable"),
                    enable,
                )
                self.assertLess(enable, events.index(f"-s {serial} shell ip -4 route get 10.0.2.2"))
            self.assert_chrome_prepared(events, launch, snapshot)

    def assert_chrome_prepared(self, events: list[str], launch: int, snapshot: str) -> None:
        flags = '-s emulator-5556 shell echo "chrome --disable-fre --no-first-run --no-default-browser-check --force-renderer-accessibility=complete" > /data/local/tmp/chrome-command-line'
        debug = "-s emulator-5556 shell settings put global debug_app com.android.chrome"
        stop = "-s emulator-5556 shell am force-stop com.android.chrome"
        if not AUTH_ENABLED:
            self.assertFalse(any("chrome" in event for event in events))
            return
        warm = (
            "-s emulator-5556 shell am start -W -a android.intent.action.VIEW"
            " -d about:blank -p com.android.chrome"
        )
        for command in (flags, debug, stop, warm):
            self.assertIn(command, events)
            self.assertLess(events.index(command), launch)
        self.assertLess(events.index(stop), events.index(flags))
        self.assertLess(events.index(flags), events.index(warm))
        save = events.index(f"-s emulator-5556 emu avd snapshot save {snapshot}")
        self.assertLess(events.index(warm), save)

    def test_maestro_passes_local_hook_arguments_to_every_run(self) -> None:
        maestro = self.root / "bin/maestro"
        self.executable(maestro, 'printf "%s\\n" "$*" >> "$EVENTS"\n')
        self.environment["PATH"] = f"{maestro.parent}:{self.environment['PATH']}"
        self.environment["BAUKIT_QA_POLL_SECONDS"] = "0"
        self.environment["BAUKIT_QA_IOS_CRASH_REPORT_SECONDS"] = "0"
        mobile = self.root / "mobile"
        (mobile / ".maestro").mkdir(parents=True)
        (mobile / ".maestro/one.yaml").write_text("appId: x\n")
        (mobile / ".qa").mkdir()
        (mobile / ".qa/ios-udid").write_text("udid-1\n")
        (self.scripts / "local.sh").write_text("qa_maestro_args=(--exclude-tags kompass)\n")

        result = subprocess.run(
            ["bash", str(self.scripts / "run-maestro.sh"), "ios"],
            env=self.environment,
            capture_output=True,
            text=True,
            check=False,
            timeout=SCRIPT_DEADLINE_SECONDS,
        )

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertRegex(
            self.events.read_text(),
            r"--device udid-1 --driver-host-port \d+ test --platform ios --env",
        )
        self.assertIn("--exclude-tags kompass .maestro/one.yaml", self.events.read_text())

    def shard_values_of_flows(self, devices: list[str], local_hooks: str = "") -> dict[str, str]:
        """The BAUKIT_QA_SHARD_ID and BAUKIT_QA_SHARD_INDEX each flow gets, by flow file."""
        self.prepare_maestro_run(devices, local_hooks)
        (self.root / "mobile/.maestro/two.yaml").write_text("appId: x\n")
        self.executable(
            self.root / "bin/maestro",
            r"""
values=""
for argument in "$@"; do
  case "$argument" in
    BAUKIT_QA_SHARD_ID=* | BAUKIT_QA_SHARD_INDEX=*) values+="${argument#BAUKIT_QA_SHARD_} " ;;
  esac
done
printf '%s %s\n' "${*: -1}" "$values" >> "$EVENTS"
""",
        )
        result = self.run_maestro_script()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        lines = self.events.read_text().splitlines()
        return {flow: values.strip() for flow, _, values in (line.partition(" ") for line in lines)}

    def test_round_robin_shards_tell_their_flows_which_shard_they_are(self) -> None:
        self.assertEqual(
            self.shard_values_of_flows(["emulator-5556", "emulator-5558"]),
            {".maestro/one.yaml": "ID=1 INDEX=0", ".maestro/two.yaml": "ID=2 INDEX=1"},
        )

    def test_an_unsharded_run_is_shard_one(self) -> None:
        self.assertEqual(
            self.shard_values_of_flows(["emulator-5556"]),
            {".maestro/one.yaml": "ID=1 INDEX=0", ".maestro/two.yaml": "ID=1 INDEX=0"},
        )

    def test_declared_shards_and_hooked_flows_tell_their_flows_which_shard_they_are(self) -> None:
        devices = ["emulator-5556", "emulator-5558"]
        for hooks in (
            "qa_maestro_shards=(.maestro/one.yaml .maestro/two.yaml)\n",
            'qa_maestro_flows() { flows=(one two); echo ".maestro/${flows[$1]}.yaml"; }\n',
        ):
            with self.subTest(hooks=hooks):
                self.assertEqual(
                    self.shard_values_of_flows(devices, hooks),
                    {".maestro/one.yaml": "ID=1 INDEX=0", ".maestro/two.yaml": "ID=2 INDEX=1"},
                )
                shutil.rmtree(self.root / "mobile/.maestro")
                shutil.rmtree(self.root / "mobile/.qa")
                self.events.unlink()

    def prepare_maestro_run(self, devices: list[str], local_hooks: str = "") -> None:
        self.executable(
            self.sdk / "platform-tools/adb",
            r"""
case "$*" in
  devices) printf '%s\tdevice\n' $ADB_SERIALS ;;
  *get-state*) echo device ;;
  *"logcat -v threadtime"*)
    echo "$$" >> "$LOGCAT_PIDS"
    echo "01-01 10:00:00.000  690  730 I ActivityManager: Start proc 1:$BAUKIT_QA_APP_ID/u0a1 for $2"
    exec sleep 60
    ;;
  *"dumpsys package com.android.chrome"*) echo "    versionName=130.0.6723.102" ;;
  *'dumpsys input_method') echo '  mIsInputViewShown=true' ;;
esac
""",
        )
        self.executable(
            self.root / "bin/maestro",
            r"""
previous=""
for argument in "$@"; do
  if [[ "$previous" == --device && "$argument" == "${FAIL_DEVICE:-}" ]]; then exit 1; fi
  if [[ "$previous" == --port && "emulator-$((argument - 1))" == "${FAIL_DEVICE:-}" ]]; then exit 1; fi
  previous="$argument"
done
""",
        )
        self.executable(self.scripts / "android-env.sh", "exit 0\n")
        self.environment["PATH"] = f"{self.root / 'bin'}:{self.environment['PATH']}"
        self.environment["BAUKIT_QA_POLL_SECONDS"] = "0"
        self.environment["BAUKIT_QA_APP_ID"] = "dev.baukit.app"
        self.environment["LOGCAT_PIDS"] = str(self.root / "logcat-pids")
        self.environment["ADB_SERIALS"] = " ".join(devices)
        mobile = self.root / "mobile"
        (mobile / ".maestro").mkdir(parents=True)
        (mobile / ".maestro/one.yaml").write_text("appId: x\n")
        (mobile / ".qa").mkdir()
        (mobile / ".qa/android-serial").write_text("".join(f"{device}\n" for device in devices))
        (self.scripts / "local.sh").write_text(local_hooks)

    def run_maestro_script(self, **environment: str) -> subprocess.CompletedProcess:
        return subprocess.run(
            ["bash", str(self.scripts / "run-maestro.sh"), "android"],
            env={**self.environment, **environment},
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )

    def assert_logcat_processes_stopped(self) -> None:
        for pid in (self.root / "logcat-pids").read_text().split():
            with self.assertRaises(ProcessLookupError):
                os.kill(int(pid), 0)

    def test_maestro_drops_device_evidence_when_the_run_passes(self) -> None:
        self.prepare_maestro_run(["emulator-5556"])
        result = self.run_maestro_script()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        debug = self.root / "mobile/maestro-debug"
        self.assertEqual(list(debug.glob("logcat-*")), [])
        self.assertEqual(list(debug.glob("chrome-version-*")), [])
        self.assertEqual(list((self.root / "mobile/.qa").glob("logcat.*")), [])
        self.assert_logcat_processes_stopped()

    def test_maestro_keeps_logcat_and_chrome_version_when_a_flow_fails(self) -> None:
        self.prepare_maestro_run(["emulator-5556"])
        result = self.run_maestro_script(FAIL_DEVICE="emulator-5556")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        debug = self.root / "mobile/maestro-debug"
        self.assertIn(
            "Start proc 1:dev.baukit.app/u0a1 for emulator-5556",
            (debug / "logcat-emulator-5556.txt").read_text(),
        )
        self.assertIn(
            "versionName=130.0.6723.102",
            (debug / "chrome-version-emulator-5556.txt").read_text(),
        )
        self.assertEqual(list((self.root / "mobile/.qa").glob("logcat.*")), [])
        self.assert_logcat_processes_stopped()

    def test_maestro_keeps_evidence_only_for_the_failing_device(self) -> None:
        self.prepare_maestro_run(
            ["emulator-5556", "emulator-5558"],
            "qa_maestro_flows() { echo .maestro/one.yaml; }\n",
        )
        result = self.run_maestro_script(FAIL_DEVICE="emulator-5558")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        debug = self.root / "mobile/maestro-debug"
        self.assertEqual(
            sorted(path.name for path in debug.glob("logcat-*")), ["logcat-emulator-5558.txt"]
        )
        self.assert_logcat_processes_stopped()

    def start_foreign_process(self) -> subprocess.Popen:
        process = subprocess.Popen([str(shutil.which("sleep")), "30"])
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        return process

    @unittest.skipUnless(HAS_BACKEND, "services.sh hooks need a generated backend")
    def test_stop_refuses_a_pid_file_that_names_a_foreign_process(self) -> None:
        fake_bin = self.root / "bin"
        self.executable(fake_bin / "docker", "exit 0\n")
        self.environment["PATH"] = f"{fake_bin}:{self.environment['PATH']}"
        state = self.root / "mobile/.qa"
        state.mkdir(parents=True)
        foreign = self.start_foreign_process()
        pid_file = state / "backend.pid"
        pid_file.write_text(f"{foreign.pid}\n")
        result = subprocess.run(
            ["bash", str(self.scripts / "services.sh"), "stop"],
            env=self.environment,
            capture_output=True,
            text=True,
            check=False,
            timeout=SCRIPT_DEADLINE_SECONDS,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("refusing to stop it", result.stderr)
        self.assertIsNone(foreign.poll())
        self.assertTrue(pid_file.exists())

    @unittest.skipUnless(HAS_BACKEND, "services.sh hooks need a generated backend")
    def test_stop_pid_file_stops_the_expected_binary_for_workers(self) -> None:
        fake_bin = self.root / "bin"
        self.executable(fake_bin / "docker", "exit 0\n")
        self.environment["PATH"] = f"{fake_bin}:{self.environment['PATH']}"
        state = self.root / "mobile/.qa"
        state.mkdir(parents=True)
        worker = self.root / "backend/target/debug/worker"
        self.executable(
            worker,
            f'exec -a "$0" {shlex.quote(sys.executable)} -c '
            "\"print('ready', flush=True); import time; time.sleep(30)\"\n",
        )
        process = subprocess.Popen([str(worker)], stdout=subprocess.PIPE, text=True)
        self.addCleanup(process.stdout.close)
        self.addCleanup(process.kill)
        self.addCleanup(process.wait)
        self.assertEqual(process.stdout.readline().strip(), "ready")
        pid_file = state / "worker.pid"
        pid_file.write_text(f"{process.pid}\n")
        (self.scripts / "local.sh").write_text(
            'qa_stop_services() { stop_pid_file "$state_dir/worker.pid" worker'
            ' "$qa_backend_bin_dir/worker"; }\n'
        )
        self.run_script("services.sh", "stop")
        self.assertIsNotNone(process.wait(timeout=10))
        self.assertFalse(pid_file.exists())

    @unittest.skipUnless(HAS_BACKEND, "services.sh hooks need a generated backend")
    def test_services_hooks_can_replace_the_stack_and_move_ports_and_state(self) -> None:
        fake_bin = self.root / "bin"
        self.executable(fake_bin / "docker", 'echo "docker $*" >> "$EVENTS"\n')
        self.environment["PATH"] = f"{fake_bin}:{self.environment['PATH']}"
        override = self.root / "override.yml"
        override.touch()
        moved = self.root / "moved-state"
        self.environment["BAUKIT_QA_STATE_DIR"] = str(moved)
        self.environment["BAUKIT_QA_COMPOSE_OVERRIDE"] = str(override)
        (self.scripts / "local.sh").write_text(
            "api_port=8280\n"
            'qa_services_start() { echo "hook start $BAUKIT_QA_API_PORT" >> "$EVENTS"; }\n'
            'qa_services_stop() { echo "hook stop" >> "$EVENTS"; }\n'
        )
        self.run_script("services.sh")
        self.run_script("services.sh", "stop")
        self.assertEqual(
            self.events.read_text().splitlines(),
            ["hook stop", "hook start 8280", "hook stop"],
        )
        self.assertTrue(moved.is_dir())
        self.assertFalse((self.root / "mobile/.qa").exists())
        (self.scripts / "local.sh").unlink()
        self.events.unlink()
        self.run_script("services.sh", "stop")
        self.assertIn(f"-f {override} down --volumes", self.events.read_text())

    @unittest.skipUnless(HAS_BACKEND, "services.sh hooks need a generated backend")
    def test_backend_binaries_come_from_the_configured_directory(self) -> None:
        fake_bin = self.root / "bin"
        custom = self.root / "custom-bins"
        self.executable(fake_bin / "docker", 'echo "docker $*" >> "$EVENTS"\n')
        self.executable(fake_bin / "curl", "exit 0\n")
        self.executable(
            fake_bin / "cargo",
            f'mkdir -p "{custom}"\n'
            f'printf "#!/bin/sh\\necho migrate-ran >> \\"$EVENTS\\"\\n" > "{custom}/migrate"\n'
            f'printf "#!/bin/bash\\nexec -a \\"\\$0\\" sleep 30\\n" > "{custom}/api"\n'
            f'chmod +x "{custom}/migrate" "{custom}/api"\n',
        )
        self.environment["PATH"] = f"{fake_bin}:{self.environment['PATH']}"
        (self.scripts / "local.sh").write_text(f'qa_backend_bin_dir="{custom}"\n')
        self.run_script("services.sh")
        self.run_script("services.sh", "stop")
        self.assertIn("migrate-ran", self.events.read_text())

    @unittest.skipUnless(HAS_BACKEND, "services.sh hooks need a generated backend")
    def test_backend_binaries_come_from_the_target_directory_of_cargo(self) -> None:
        fake_bin = self.root / "bin"
        self.executable(fake_bin / "docker", "exit 0\n")
        self.executable(fake_bin / "curl", "exit 0\n")
        self.executable(
            fake_bin / "cargo",
            'bins="$CARGO_TARGET_DIR/debug"\n'
            'mkdir -p "$bins"\n'
            'printf "#!/bin/sh\\necho migrate-ran >> \\"$EVENTS\\"\\n" > "$bins/migrate"\n'
            'printf "#!/bin/bash\\nexec -a \\"\\$0\\" sleep 30\\n" > "$bins/api"\n'
            'chmod +x "$bins/migrate" "$bins/api"\n',
        )
        self.environment["PATH"] = f"{fake_bin}:{self.environment['PATH']}"
        self.environment["CARGO_TARGET_DIR"] = str(self.root / "shared-target")
        self.run_script("services.sh")
        self.run_script("services.sh", "stop")
        self.assertIn("migrate-ran", self.events.read_text())

    @unittest.skipUnless(HAS_BACKEND, "services.sh hooks need a generated backend")
    def test_services_local_hooks_run_around_the_api(self) -> None:
        fake_bin = self.root / "bin"
        self.executable(fake_bin / "docker", 'echo "docker $*" >> "$EVENTS"\n')
        self.executable(fake_bin / "curl", "exit 0\n")
        self.executable(
            fake_bin / "cargo",
            'echo "cargo $*" >> "$EVENTS"\n'
            f'target="{self.root}/backend/target/debug"\n'
            'mkdir -p "$target"\n'
            'printf "#!/bin/sh\\nexit 0\\n" > "$target/migrate"\n'
            'printf "#!/bin/bash\\nexec -a \\"\\$0\\" sleep 30\\n" > "$target/api"\n'
            'chmod +x "$target/migrate" "$target/api"\n',
        )
        self.environment["PATH"] = f"{fake_bin}:{self.environment['PATH']}"
        (self.scripts / "local.sh").write_text(
            "qa_compose_services=(postgres redis)\n"
            "qa_cargo_bins=(seed-catalog)\n"
            'qa_services_env() { echo "hook env" >> "$EVENTS"; }\n'
            'qa_before_api() { echo "hook before-api" >> "$EVENTS"; }\n'
            'qa_after_api() { echo "hook after-api" >> "$EVENTS"; }\n'
            'qa_stop_services() { echo "hook stop" >> "$EVENTS"; }\n'
        )

        self.run_script("services.sh")
        started = self.events.read_text().splitlines()
        self.run_script("services.sh", "stop")
        stopped = self.events.read_text().splitlines()[len(started) :]

        up = next(index for index, event in enumerate(started) if "up -d --wait" in event)
        self.assertTrue(started[up].endswith("up -d --wait postgres redis"))
        build = next(
            index for index, event in enumerate(started) if event.startswith("cargo build")
        )
        self.assertTrue(started[build].endswith("--bin migrate --bin api --bin seed-catalog"))
        order = [
            started.index(event) for event in ("hook env", "hook before-api", "hook after-api")
        ]
        self.assertEqual(order, sorted(order))
        self.assertLess(up, order[0])
        self.assertLess(order[0], build)
        self.assertLess(build, order[1])
        self.assertEqual(stopped[0], "hook stop")

    def test_hanging_app_install_is_bounded(self) -> None:
        emulator_args = self.root / "emulator-args"
        self.environment["EMULATOR_ARGS"] = str(emulator_args)
        self.executable(
            self.sdk / "platform-tools/adb",
            r"""
if [[ "$*" == *'install -r '* ]]; then exec sleep 60; fi
if [[ "$*" == devices ]]; then printf 'List of devices attached\n'; fi
if [[ "$*" == *'getprop sys.boot_completed' && -f "$EMULATOR_ARGS" ]]; then echo 1; fi
if [[ "$*" == *'pidof com.android.systemui' ]]; then echo 321; fi
if [[ "$*" == *'dumpsys window displays' ]]; then echo '  mCurrentFocus=Window{1 u0 launcher}'; fi
if [[ "$*" == *'.keyguard.KeyguardService' ]]; then echo 'SERVICE com.android.systemui/.keyguard.KeyguardService 1 pid=321'; fi
if [[ "$*" == *'cat /proc/stat' ]]; then printf 'cpu  10 0 10 80 0 0 0 0 0 0\ncpu0 10 0 10 80 0 0 0 0 0 0\n'; fi
if [[ "$*" == *'emu avd snapshot save '* ]]; then mkdir -p "$ANDROID_AVD_HOME/test-qa.avd/snapshots/${@: -1}"; echo OK; fi
""",
        )
        self.executable(
            self.sdk / "emulator/emulator", 'printf "%s\\n" "$@" -- >> "$EMULATOR_ARGS"\n'
        )
        self.base_avd()
        self.executable(self.scripts / "services.sh", "exit 0\n")
        apk = self.root / "mobile/android/app/build/outputs/apk/debug/app-debug.apk"
        apk.parent.mkdir(parents=True)
        apk.touch()
        started = time.monotonic()
        result = subprocess.run(
            ["bash", str(self.scripts / "android-env.sh")],
            env={
                **self.environment,
                "BAUKIT_QA_POLL_SECONDS": "0",
                "BAUKIT_QA_HEADLESS": "1",
                "BAUKIT_QA_ANDROID_WIFI": "0",
                "BAUKIT_QA_ADB_TIMEOUT_SECONDS": "2",
            },
            capture_output=True,
            text=True,
            check=False,
            timeout=30,
        )
        self.assertEqual(result.returncode, 124, result.stdout + result.stderr)
        self.assertIn("ADB command timed out", result.stderr)
        self.assertIn("install -r", result.stderr)
        self.assertLess(time.monotonic() - started, 30)

    def test_android_setup_keeps_ownership_when_device_probe_fails(self) -> None:
        self.executable(self.sdk / "emulator/emulator", 'echo emulator >> "$EVENTS"\n')
        self.executable(self.scripts / "services.sh", 'echo services >> "$EVENTS"\n')
        state = self.root / "mobile/.qa"
        state.mkdir()
        owned = state / "android-owned"
        owned.touch()
        serial = state / "android-serial"
        serial.write_text("emulator-5556\n")
        apk = self.root / "mobile/android/app/build/outputs/apk/debug/app-debug.apk"
        apk.parent.mkdir(parents=True)
        apk.touch()
        for probe in ("exit 7", "exec sleep 60"):
            with self.subTest(probe=probe):
                emulator = subprocess.Popen(
                    [
                        "sh",
                        "-c",
                        'while kill -0 "$TEST_RUNNER_PID"; do sleep 0.1; done',
                        "sh",
                        "-avd",
                        "test-qa",
                    ],
                    env=self.environment,
                )
                self.addCleanup(emulator.wait)
                self.addCleanup(emulator.kill)
                (state / "android-emulator-5556.pid").write_text(f"{emulator.pid}\n")
                self.events.unlink(missing_ok=True)
                self.executable(
                    self.sdk / "platform-tools/adb",
                    f"""
if [[ "$*" == devices ]]; then
  printf 'List of devices attached\\nemulator-5556\\tdevice\\n'
  {probe}
fi
if [[ "$*" == *'getprop sys.boot_completed' ]]; then echo 1; fi
""",
                )
                result = subprocess.run(
                    ["bash", str(self.scripts / "android-env.sh")],
                    env={
                        **self.environment,
                        "BAUKIT_QA_ADB_TIMEOUT_SECONDS": "0.2",
                        "BAUKIT_QA_STOP_TIMEOUT_SECONDS": "0.5",
                    },
                    capture_output=True,
                    text=True,
                    check=False,
                    timeout=SCRIPT_DEADLINE_SECONDS,
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("ownership state was kept", result.stderr)
                self.assertEqual(self.events.read_text().splitlines(), ["services"])
                self.assertTrue(owned.exists())
                self.assertTrue(serial.exists())


class AndroidPollIntervalTest(unittest.TestCase):
    POLL_SECONDS = 0.25

    def setUp(self) -> None:
        self.android_adb = load_android_adb()
        poll = patch.dict(os.environ, {"BAUKIT_QA_POLL_SECONDS": str(self.POLL_SECONDS)})
        poll.start()
        self.addCleanup(poll.stop)

    def test_boot_wait_polls_at_the_configured_interval(self) -> None:
        command = ["adb", "-s", "emulator-5556", "shell", "getprop", "sys.boot_completed"]
        probes = [
            subprocess.CompletedProcess(command, 0, stdout="0\n"),
            subprocess.CompletedProcess(command, 0, stdout="1\n"),
        ]
        with (
            patch.object(self.android_adb.subprocess, "run", side_effect=probes),
            patch.object(self.android_adb.time, "sleep") as sleep,
        ):
            status = self.android_adb.wait_for_boot("adb", "emulator-5556", 10, 60)
        self.assertEqual(status, 0)
        sleep.assert_called_once_with(self.POLL_SECONDS)

    def test_stop_wait_polls_at_the_configured_interval(self) -> None:
        listings = ["List of devices attached\nR5CT1234\tdevice\n", "List of devices attached\n"]
        probes = [
            subprocess.CompletedProcess(["adb", "devices"], 0, stdout=listing)
            for listing in listings
        ]
        clock = FakeClock()
        with (
            patch.object(self.android_adb.subprocess, "run", side_effect=probes),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            status = self.android_adb.wait_for_stop(
                "adb",
                self.android_adb.Emulator("R5CT1234"),
                10,
                60,
                timing=self.android_adb.Timing(clock=clock, sleep=clock.sleep),
            )
        self.assertEqual(status, 0)
        self.assertEqual(clock.sleeps, [self.POLL_SECONDS])


class HostLoadWaitTest(unittest.TestCase):
    def setUp(self) -> None:
        self.android_adb = load_android_adb()
        self.clock = FakeClock()
        self.timing = self.android_adb.Timing(clock=self.clock, sleep=self.clock.sleep)

    def wait(self, loads: list[float], timeout: float) -> tuple[int, str]:
        readings = iter(loads)
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            status = self.android_adb.wait_for_load(
                2.0, timeout, lambda: next(readings), self.timing
            )
        return status, stderr.getvalue()

    def test_load_under_the_limit_starts_at_once(self) -> None:
        self.assertEqual(self.wait([1.5], 600), (0, ""))
        self.assertEqual(self.clock.sleeps, [])

    def test_high_load_waits_until_it_falls(self) -> None:
        status, message = self.wait([3.1, 2.5, 1.9], 600)
        self.assertEqual(status, 0)
        self.assertEqual(self.clock.sleeps, [15, 15])
        self.assertIn("host load is 3.10 per core", message)
        self.assertIn("fell to 1.90", message)

    def test_wait_is_bounded_and_names_the_setting(self) -> None:
        status, message = self.wait([3.0] * 10, 40)
        self.assertEqual(status, 1)
        self.assertEqual(self.clock.sleeps, [15, 15, 10])
        self.assertIn("stayed above 2 per core for 40 s", message)
        self.assertIn("BAUKIT_QA_ANDROID_MAX_LOAD_PER_CORE", message)

    def test_mode_rejects_a_nonpositive_limit(self) -> None:
        with (
            patch.dict(os.environ, {"BAUKIT_QA_ANDROID_MAX_LOAD_PER_CORE": "0"}),
            self.assertRaises(ValueError),
        ):
            self.android_adb.wait_for_load_mode(10)


class SpareCapacityTest(unittest.TestCase):
    def setUp(self) -> None:
        self.android_adb = load_android_adb()
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.proc = Path(directory.name)

    def reasons(self, load: str, **values) -> list[str]:
        return self.android_adb.pressure_reasons(write_proc(self.proc, load, **values), 10)

    def test_quiet_host_has_spare_capacity(self) -> None:
        self.assertEqual(self.reasons("6.00 8/900", available_kib=360, psi_cpu="16.00"), [])

    def test_each_value_past_half_its_limit_is_named(self) -> None:
        self.assertEqual(
            self.reasons("6.10 9/900", available_kib=350, psi_cpu="16.50"),
            ["load 0.61 per core", "runnable 0.90 per core", "MemAvailable 35%", "psi cpu 16.50"],
        )

    def test_missing_pressure_files_are_skipped(self) -> None:
        (self.proc / "pressure").mkdir()
        (self.proc / "loadavg").write_text("0.10 0.10 0.10 1/10 7\n")
        self.assertEqual(self.android_adb.pressure_reasons(self.proc, 10), [])

    def test_mode_reports_an_unreadable_host_as_busy(self) -> None:
        stdout = io.StringIO()
        with (
            patch.dict(os.environ, {"BAUKIT_QA_PROC_ROOT": str(self.proc / "missing")}),
            contextlib.redirect_stdout(stdout),
        ):
            self.assertEqual(self.android_adb.spare_capacity_mode(10), 1)
        self.assertIn("host pressure unreadable", stdout.getvalue())


class SeedCloneTest(unittest.TestCase):
    SNAPSHOT = "baukit-clean-0123456789ab"

    def setUp(self) -> None:
        self.android_adb = load_android_adb()
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.base = Path(directory.name) / "test-qa.avd"
        self.clone = Path(directory.name) / "test-qa-1.avd"
        (self.base / "snapshots" / self.SNAPSHOT).mkdir(parents=True)
        (self.base / "snapshots" / self.SNAPSHOT / "ram.bin").write_text("ram")
        (self.base / "snapshots" / self.SNAPSHOT / "hardware.ini").write_text(
            f"avd.name = test-qa\navd.id = test-qa\n"
            f"disk.dataPartition.path = {self.base}/userdata-qemu.img\n"
        )
        (self.base / f"{self.SNAPSHOT}.ready").touch()
        for name in (
            "userdata-qemu.img",
            "userdata-qemu.img.qcow2",
            "version_num.cache",
            "config.ini",
            "hardware-qemu.ini",
        ):
            (self.base / name).write_text(name)
        self.clone.mkdir()
        (self.clone / "config.ini").write_text("clone config")

    def seed(self, running: bool = False) -> int:
        with contextlib.redirect_stdout(io.StringIO()):
            return self.android_adb.seed_clone(self.base, self.clone, self.SNAPSHOT, running)

    def test_copies_disks_and_the_snapshot_but_not_the_config(self) -> None:
        self.assertEqual(self.seed(), 0)
        self.assertEqual(
            (self.clone / "userdata-qemu.img.qcow2").read_text(), "userdata-qemu.img.qcow2"
        )
        self.assertEqual((self.clone / "snapshots" / self.SNAPSHOT / "ram.bin").read_text(), "ram")
        self.assertTrue((self.clone / f"{self.SNAPSHOT}.ready").is_file())
        self.assertEqual((self.clone / "version_num.cache").read_text(), "version_num.cache")
        self.assertEqual((self.clone / "config.ini").read_text(), "clone config")
        self.assertFalse((self.clone / "hardware-qemu.ini").exists())

    def test_points_the_copied_snapshot_hardware_at_the_clone(self) -> None:
        self.assertEqual(self.seed(), 0)
        self.assertEqual(
            (self.clone / "snapshots" / self.SNAPSHOT / "hardware.ini").read_text(),
            "avd.name = test-qa-1\navd.id = test-qa-1\n"
            f"disk.dataPartition.path = {self.clone}/userdata-qemu.img\n",
        )
        self.assertIn(
            "avd.name = test-qa\n",
            (self.base / "snapshots" / self.SNAPSHOT / "hardware.ini").read_text(),
        )

    def test_refuses_a_running_base_or_one_without_the_snapshot(self) -> None:
        self.assertEqual(self.seed(running=True), 1)
        (self.base / f"{self.SNAPSHOT}.ready").unlink()
        self.assertEqual(self.seed(), 1)
        self.assertEqual(sorted(path.name for path in self.clone.iterdir()), ["config.ini"])

    def test_running_avd_is_matched_by_name_and_avd_home(self) -> None:
        homes = self.base.parent
        with tempfile.TemporaryDirectory() as proc:
            for pid, home in (("42", homes), ("43", Path("/elsewhere"))):
                (Path(proc) / pid).mkdir()
                (Path(proc) / pid / "cmdline").write_bytes(b"qemu\0-avd\0test-qa\0")
                (Path(proc) / pid / "environ").write_bytes(f"ANDROID_AVD_HOME={home}\0".encode())
            self.assertTrue(self.android_adb.avd_running(self.base, Path(proc)))
            self.assertFalse(self.android_adb.avd_running(self.clone, Path(proc)))
            (Path(proc) / "42/environ").unlink()
            self.assertTrue(self.android_adb.avd_running(self.base, Path(proc)))
            (Path(proc) / "42/cmdline").unlink()
            self.assertFalse(self.android_adb.avd_running(self.base, Path(proc)))

    def test_a_process_without_an_avd_home_uses_the_default_one(self) -> None:
        default = Path("/home/dev/.android/avd/test-qa.avd")
        with tempfile.TemporaryDirectory() as proc:
            process = Path(proc) / "42"
            process.mkdir()
            (process / "cmdline").write_bytes(b"qemu\0-avd\0test-qa\0")
            (process / "environ").write_bytes(b"HOME=/home/dev\0")
            self.assertFalse(self.android_adb.avd_running(self.base, Path(proc)))
            self.assertTrue(self.android_adb.avd_running(default, Path(proc)))
            for moved in (b"ANDROID_EMULATOR_HOME", b"ANDROID_SDK_HOME", b"ANDROID_USER_HOME"):
                with self.subTest(moved=moved):
                    (process / "environ").write_bytes(b"HOME=/home/dev\0" + moved + b"=/moved\0")
                    self.assertTrue(self.android_adb.avd_running(self.base, Path(proc)))

    def test_a_foreign_process_that_starts_a_program_does_not_run_the_avd(self) -> None:
        with (
            tempfile.TemporaryDirectory() as proc,
            patch.object(self.android_adb, "process_avd_home", side_effect=[None, "/elsewhere"]),
        ):
            (Path(proc) / "42").mkdir()
            (Path(proc) / "42/cmdline").write_bytes(b"qemu\0-avd\0test-qa\0")
            self.assertFalse(self.android_adb.avd_running(self.base, Path(proc)))


class GoogleOnlyFlowTests(unittest.TestCase):
    TAG_WITH_REASON = re.compile(r"\bgoogle-only\b[^#\n]*\s#\s*\S")

    def test_each_flow_that_only_google_can_run_says_why_beside_the_tag(self) -> None:
        flows = SCRIPTS.parent.parent / ".maestro"
        without_reason = [
            str(path.relative_to(flows))
            for path in sorted(flows.rglob("*"))
            if path.suffix in {".yaml", ".yml"} and self.lacks_reason(path)
        ]
        self.assertEqual(without_reason, [])

    def test_a_reason_counts_only_on_the_line_of_the_tag(self) -> None:
        headers = {
            "tags: [google-only]": True,
            "tags: [google-only] #": True,
            "tags:\n  - google-only\n  - slow # takes a minute": True,
            "tags:\n  - google-only # needs a browser": False,
            "tags: [slow, google-only] # needs a browser": False,
            "tags: [slow]": False,
        }
        with tempfile.TemporaryDirectory() as directory:
            flow = Path(directory) / "flow.yaml"
            for header, lacks in headers.items():
                with self.subTest(header):
                    flow.write_text(f"{header}\n---\n- launchApp # opens the app\n")
                    self.assertEqual(self.lacks_reason(flow), lacks)

    def lacks_reason(self, flow: Path) -> bool:
        tags = SCRIPTS / "maestro-tags.py"
        selected = subprocess.run(
            [sys.executable, str(tags), str(flow), "--", "--include-tags", "google-only"],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertIn(selected.returncode, (0, 1), selected.stderr)
        header = re.split(r"^---", flow.read_text(), maxsplit=1, flags=re.MULTILINE)[0]
        return selected.returncode == 0 and not self.TAG_WITH_REASON.search(header)


class FakeClock:
    def __init__(self) -> None:
        self.now = 0.0
        self.sleeps: list[float] = []

    def __call__(self) -> float:
        return self.now

    def sleep(self, seconds: float) -> None:
        self.sleeps.append(seconds)
        self.now += seconds


if __name__ == "__main__":
    unittest.main()
