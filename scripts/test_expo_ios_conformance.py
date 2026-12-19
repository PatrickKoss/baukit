from __future__ import annotations

import os
import re
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

from process_runner import run_process, start_process
from test_android_qa import TEMPLATES, render

REPOSITORY = Path(__file__).resolve().parents[1]
QA_SCRIPTS = "templates/mobile/mobile/scripts/qa"
RUN_TIMEOUT_SECONDS = 60
XCODEBUILD_STATUS = 65
SQLITE_PASS = "BAUKIT_SQLITE_CONFORMANCE_PASS 33"
VECTORS_PASS = "BAUKIT_HERMES_VECTORS_PASS {}"
GRANTED_PASS = "BAUKIT_NOTIFICATIONS_GRANTED_PASS {}"
DENIED_PASS = "BAUKIT_NOTIFICATIONS_DENIED_PASS {}"

XCRUN = r"""
shift
printf 'simctl %s\n' "$*" >> "$EVENTS"
container="$STATE/container"
case "$1" in
  create) echo TEST-UDID ;;
  install) mkdir -p "$container/Documents" ;;
  erase) rm -rf "$container" ;;
  get_app_container) [[ -d "$container" ]] && echo "$container" ;;
  launch) exec start-app "$APP_RESULT" ;;
esac
"""

START_APP = r"""
[[ -z "$1" ]] || printf '%s\n' "$1" > "$STATE/container/Documents/conformance-result.txt"
if [[ -n "${CRASH_BUNDLE:-}" ]]; then
  reports="$HOME/Library/Logs/DiagnosticReports"
  mkdir -p "$reports"
  printf '{"bundleID": "%s"}\n{"procPath": "/Devices/TEST-UDID/app"}\n' "$CRASH_BUNDLE" \
    > "$reports/app.ips"
fi
"""

COREPACK = r"""
printf 'corepack %s\n' "$*" >> "$EVENTS"
case "$*" in
  *"expo prebuild"*) mkdir -p "$3/ios/Conformance.xcworkspace" ;;
  *"expo start"*)
    sleep 600 &
    echo "$!" > "$STATE/metro"
    wait
    ;;
esac
"""

XCODEBUILD = r"""
printf 'xcodebuild %s\n' "$*" >> "$EVENTS"
printf 'xcodebuild-env PREBUILT=%s RN_DEP=%s CCACHE_DIR=%s\n' \
  "${RCT_USE_PREBUILT_RNCORE:-}" "${RCT_USE_RN_DEP:-}" "${CCACHE_DIR:-}" >> "$EVENTS"
[[ -z "${BUILD_STATUS:-}" ]] || exit "$BUILD_STATUS"
while [[ "$1" != -derivedDataPath ]]; do shift; done
mkdir -p "$2/Build/Products/Debug-iphonesimulator/Conformance.app"
"""

CURL = r"""
metro_pid="$(cat "$STATE/metro" 2>/dev/null || true)"
if [[ -z "${PORT_IN_USE:-}" ]]; then
  [[ -n "$metro_pid" ]] && kill -0 "$metro_pid" 2>/dev/null &&
    ! grep -q '^State:[[:space:]]*Z' "/proc/$metro_pid/status" 2>/dev/null || exit 7
fi
if [[ "$*" == *.bundle* ]]; then
  url="${!#}"
  echo "bundle for ${url##*app=}" >> "$EVENTS"
  [[ -z "${BUNDLE_BROKEN:-}" ]] || exit 22
fi
echo packager-status:running
"""

MAESTRO = r"""
if [[ "$*" == --version ]]; then echo "${MAESTRO_VERSION}"; exit 0; fi
printf 'maestro %s\n' "$*" >> "$EVENTS"
if ((${MAESTRO_DRIVER_STARTUP_TIMEOUT:-120000} < ${DRIVER_START_MILLISECONDS:-0})); then
  echo "iOS driver not ready in time" >&2
  exit 1
fi
flow_log="$(sed -E 's/.*--debug-output ([^ ]+).*/\1/' <<< "$*")/.maestro/tests/2026-12-13_062758"
mkdir -p "$flow_log"
runs="$(grep -c '^maestro ' "$EVENTS")"
taps="${PROMPT_TAPS:-1}"
((runs > ${DRIVER_DEATHS:-0})) || taps="${TAPS_BEFORE_DEATH:-0}"
for ((tap = 0; tap < taps; tap++)); do
  echo "06:29:22.959 [ INFO] maestro.Maestro.screenshotBasedTap: Try tapping at (127, 529) using" \
    >> "$flow_log/maestro.log"
done
if ((runs <= ${DRIVER_DEATHS:-0})); then
  echo "20:01:14.031 [ERROR] Device unreachable while processing deviceInfo command" \
    >> "$flow_log/maestro.log"
  exit 1
fi
case "$*" in
  *"ANSWER=Allow "*) start-app "$ALLOW_RESULT" ;;
  *"ANSWER=Don.t Allow "*) start-app "$DENY_RESULT" ;;
esac
[[ -z "${PROMPT_MISSING:-}" ]] || exit 1
"""


def is_running(pid: int) -> bool:
    try:
        return "\nState:\tZ" not in Path(f"/proc/{pid}/status").read_text(encoding="utf-8")
    except FileNotFoundError:
        return False


class ExpoIosTestCase(unittest.TestCase):
    """Runs a real run-ios.sh in a copy of the tree, with stand-ins for what only a Mac has."""

    example = ""

    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.state = self.root / "state"
        self.state.mkdir()
        self.events = self.root / "events"
        self.events.touch()
        self.copy("scripts/expo-conformance.sh")
        self.copy("scripts/expo-ios-conformance.sh")
        self.copy(f"{QA_SCRIPTS}/ios-app-crashes.py")
        self.copy(f"{QA_SCRIPTS}/install-maestro.sh")
        self.run_script = self.copy(f"examples/{self.example}/scripts/run-ios.sh")
        self.artifacts = self.root / "examples" / self.example / "artifacts"
        self.tools = self.root / "tools"
        self.tools.mkdir()
        self.tool("uname", '[[ "$1" == -m ]] && echo arm64 || echo Darwin')
        self.tool(
            "pod",
            "printf 'pod-env PREBUILT=%s RN_DEP=%s\\n' "
            '"${RCT_USE_PREBUILT_RNCORE:-}" "${RCT_USE_RN_DEP:-}" >> "$EVENTS"',
        )
        for name, body in (
            ("xcrun", XCRUN),
            ("start-app", START_APP),
            ("corepack", COREPACK),
            ("xcodebuild", XCODEBUILD),
            ("curl", CURL),
            ("maestro", MAESTRO),
        ):
            self.tool(name, body)
        self.environment = {
            "PATH": f"{self.tools}{os.pathsep}{os.environ['PATH']}",
            "HOME": str(self.root),
            "EVENTS": str(self.events),
            "STATE": str(self.state),
            "BAUKIT_IOS_RESULT_SECONDS": "2",
        }

    def copy(self, name: str) -> Path:
        target = self.root / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(REPOSITORY / name, target)
        return target

    def tool(self, name: str, body: str) -> None:
        path = self.tools / name
        path.write_text(f"#!/usr/bin/env bash\n{body}\n", encoding="utf-8")
        path.chmod(0o755)

    def run_app(self, **environment: str) -> subprocess.CompletedProcess[str]:
        return run_process(
            [str(self.run_script)],
            env={**self.environment, **environment},
            text=True,
            capture_output=True,
            timeout=RUN_TIMEOUT_SECONDS,
        )

    def assert_stopped(self) -> None:
        self.assertEqual(
            self.events.read_text(encoding="utf-8").splitlines()[-2:],
            ["simctl shutdown TEST-UDID", "simctl delete TEST-UDID"],
        )
        metro = int((self.state / "metro").read_text(encoding="utf-8"))
        deadline = time.monotonic() + 5
        while is_running(metro) and time.monotonic() < deadline:
            time.sleep(0.05)
        self.assertFalse(is_running(metro), "Metro still runs")


class SqliteRunTest(ExpoIosTestCase):
    example = "expo-sqlite-conformance"

    def test_the_pass_marker_passes_and_leaves_nothing_running(self) -> None:
        result = self.run_app(APP_RESULT=SQLITE_PASS)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(SQLITE_PASS, result.stdout)
        self.assert_stopped()

    def test_a_failure_result_fails_with_its_text(self) -> None:
        result = self.run_app(APP_RESULT="BAUKIT_SQLITE_CONFORMANCE_FAIL record CRUD")

        self.assertEqual(result.returncode, 1)
        self.assertIn("record CRUD", result.stderr)
        self.assert_stopped()

    def test_a_result_without_the_marker_times_out(self) -> None:
        result = self.run_app(APP_RESULT="something else")

        self.assertEqual(result.returncode, 1)
        self.assertIn("Timed out waiting for: BAUKIT_SQLITE_CONFORMANCE_PASS", result.stderr)
        self.assert_stopped()

    def test_no_result_times_out_and_an_earlier_one_does_not_count(self) -> None:
        earlier = self.state / "container/Documents/conformance-result.txt"
        earlier.parent.mkdir(parents=True)
        earlier.write_text(SQLITE_PASS, encoding="utf-8")

        result = self.run_app(APP_RESULT="")

        self.assertEqual(result.returncode, 1)
        self.assertIn("Timed out waiting for: BAUKIT_SQLITE_CONFORMANCE_PASS", result.stderr)
        self.assert_stopped()

    def test_a_crash_fails_even_after_a_pass_and_keeps_the_report(self) -> None:
        for app_result in ("", SQLITE_PASS):
            with self.subTest(app_result=app_result):
                result = self.run_app(
                    APP_RESULT=app_result, CRASH_BUNDLE="dev.baukit.sqliteconformance"
                )

                self.assertEqual(result.returncode, 1)
                self.assertIn("dev.baukit.sqliteconformance crashed", result.stderr)
                self.assertNotIn("Timed out", result.stderr)
                self.assertTrue((self.artifacts / "app.ips").is_file())
                self.assert_stopped()

    def test_a_failed_build_keeps_its_status_and_creates_no_simulator(self) -> None:
        result = self.run_app(APP_RESULT=SQLITE_PASS, BUILD_STATUS=str(XCODEBUILD_STATUS))

        self.assertEqual(result.returncode, XCODEBUILD_STATUS)
        self.assertNotIn("simctl", self.events.read_text(encoding="utf-8"))

    def test_the_bundle_is_ready_before_the_simulator_boots(self) -> None:
        result = self.run_app(APP_RESULT=SQLITE_PASS)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertRegex(
            self.events.read_text(encoding="utf-8"),
            r"(?s)bundle for dev\.baukit\.sqliteconformance\n.*simctl bootstatus",
        )

    def test_a_bundle_that_does_not_build_fails_without_a_simulator(self) -> None:
        result = self.run_app(APP_RESULT=SQLITE_PASS, BUNDLE_BROKEN="1")

        self.assertEqual(result.returncode, 1)
        self.assertIn("Metro did not build the app's JavaScript", result.stderr)
        self.assertNotIn("simctl", self.events.read_text(encoding="utf-8"))

    def test_a_foreign_server_on_the_metro_port_fails(self) -> None:
        result = self.run_app(APP_RESULT=SQLITE_PASS, PORT_IN_USE="1")

        self.assertEqual(result.returncode, 1)
        self.assertIn("Port 8081 is in use", result.stderr)
        self.assertFalse((self.state / "metro").exists())

    def test_a_terminated_run_stops_metro_and_the_simulator(self) -> None:
        environment = {
            **self.environment,
            "APP_RESULT": "",
            "BAUKIT_IOS_RESULT_SECONDS": str(RUN_TIMEOUT_SECONDS),
        }
        process = start_process(
            [str(self.run_script)],
            env=environment,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.addCleanup(process.kill)
        deadline = time.monotonic() + RUN_TIMEOUT_SECONDS
        while "simctl launch" not in self.events.read_text(encoding="utf-8"):
            self.assertLess(time.monotonic(), deadline, "the app never started")
            time.sleep(0.05)

        process.terminate()

        self.assertNotEqual(process.wait(RUN_TIMEOUT_SECONDS), 0)
        self.assert_stopped()

    def test_linux_is_a_failure_and_never_a_pass(self) -> None:
        self.tool("uname", "echo Linux")

        result = self.run_app(APP_RESULT=SQLITE_PASS)

        self.assertEqual(result.returncode, 1)
        self.assertIn("requires macOS", result.stderr)


class NotificationsRunTest(ExpoIosTestCase):
    example = "expo-notifications-conformance"

    def setUp(self) -> None:
        super().setUp()
        pin = run_process(
            ["bash", str(REPOSITORY / QA_SCRIPTS / "install-maestro.sh"), "version"],
            text=True,
            capture_output=True,
            check=True,
        )
        self.environment.update(
            MAESTRO_VERSION=pin.stdout.strip(),
            ALLOW_RESULT=f"{VECTORS_PASS}\n{GRANTED_PASS}",
            DENY_RESULT=f"{VECTORS_PASS}\n{DENIED_PASS}",
        )

    def test_both_answers_pass_on_an_erased_simulator(self) -> None:
        result = self.run_app()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(GRANTED_PASS, result.stdout)
        self.assertIn(DENIED_PASS, result.stdout)
        events = self.events.read_text(encoding="utf-8")
        self.assertRegex(events, r"(?s)ANSWER=Allow .*simctl erase TEST-UDID.*ANSWER=Don.t Allow ")
        self.assert_stopped()

    def test_a_vector_mismatch_fails(self) -> None:
        mismatch = "BAUKIT_NOTIFICATIONS_CONFORMANCE_FAIL 1 vector(s) disagree"

        result = self.run_app(ALLOW_RESULT=mismatch)

        self.assertEqual(result.returncode, 1)
        self.assertIn(mismatch, result.stderr)
        self.assert_stopped()

    def test_a_granted_result_after_the_denial_fails(self) -> None:
        result = self.run_app(DENY_RESULT=f"{VECTORS_PASS}\n{GRANTED_PASS}")

        self.assertEqual(result.returncode, 1)
        self.assertIn("BAUKIT_NOTIFICATIONS_DENIED_PASS", result.stderr)
        self.assert_stopped()

    def test_a_prompt_that_never_appears_fails_with_the_text_of_the_app(self) -> None:
        mismatch = "BAUKIT_NOTIFICATIONS_CONFORMANCE_FAIL 1 vector(s) disagree"

        result = self.run_app(PROMPT_MISSING="1", ALLOW_RESULT=mismatch)

        self.assertEqual(result.returncode, 1)
        self.assertIn(mismatch, result.stderr)
        self.assert_stopped()

    def test_the_output_names_the_taps_on_each_button(self) -> None:
        result = self.run_app(PROMPT_TAPS="3")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Tapped 'Allow' 3 time(s), 2 repeat(s)", result.stdout)
        self.assertIn("Tapped 'Don.t Allow' 3 time(s), 2 repeat(s)", result.stdout)

    def test_a_flow_without_a_counted_tap_fails(self) -> None:
        result = self.run_app(PROMPT_TAPS="0")

        self.assertEqual(result.returncode, 1)
        self.assertIn("no tap on 'Allow'", result.stderr)
        self.assert_stopped()

    def maestro_runs(self, answer: str) -> int:
        return self.events.read_text(encoding="utf-8").count(f"ANSWER={answer} ")

    def test_a_driver_that_died_before_any_tap_gets_one_more_run(self) -> None:
        result = self.run_app(DRIVER_DEATHS="1")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("driver died before a tap on 'Allow'", result.stderr)
        self.assertEqual(self.maestro_runs("Allow"), 2)
        self.assertEqual(self.maestro_runs("Don.t Allow"), 1)
        self.assertRegex(
            self.events.read_text(encoding="utf-8"),
            r"(?s)ANSWER=Allow .*simctl erase TEST-UDID.*ANSWER=Allow ",
        )

    def test_a_driver_that_dies_again_fails_after_the_second_run(self) -> None:
        result = self.run_app(DRIVER_DEATHS="9")

        self.assertEqual(result.returncode, 1)
        self.assertEqual(self.maestro_runs("Allow"), 2)
        self.assert_stopped()

    def test_a_driver_that_died_after_a_tap_is_not_run_again(self) -> None:
        result = self.run_app(DRIVER_DEATHS="1", TAPS_BEFORE_DEATH="1")

        self.assertEqual(result.returncode, 1)
        self.assertEqual(self.maestro_runs("Allow"), 1)
        self.assert_stopped()

    def test_a_maestro_driver_that_starts_after_five_minutes_is_awaited(self) -> None:
        result = self.run_app(DRIVER_START_MILLISECONDS="300000")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(DENIED_PASS, result.stdout)

    def test_another_maestro_version_fails_before_the_build(self) -> None:
        result = self.run_app(MAESTRO_VERSION="1.0.0")

        self.assertEqual(result.returncode, 1)
        self.assertIn("is required (found 1.0.0)", result.stderr)
        self.assertNotIn("corepack", self.events.read_text(encoding="utf-8"))


class DeviceRunTest(ExpoIosTestCase):
    example = "expo-device-conformance"

    VECTORS = (
        'BAUKIT_HERMES_VECTORS_PASS {"zonedTime":152,"notificationPlan":88,"deviceZone":"UTC"}'
    )
    SQLITE = 'BAUKIT_SQLITE_CONFORMANCE_PASS {"passed":46}'
    GRANTED = (
        "BAUKIT_NOTIFICATIONS_GRANTED_PASS "
        '{"permission":"granted","trigger":{"type":"timeInterval"}}'
    )
    DENIED = (
        'BAUKIT_NOTIFICATIONS_DENIED_PASS {"status":"denied","canAskAgain":false,"mapped":"denied"}'
    )

    def setUp(self) -> None:
        super().setUp()
        pin = run_process(
            ["bash", str(REPOSITORY / QA_SCRIPTS / "install-maestro.sh"), "version"],
            text=True,
            capture_output=True,
            check=True,
        )
        self.environment.update(
            MAESTRO_VERSION=pin.stdout.strip(),
            ALLOW_RESULT=f"{self.VECTORS}\n{self.SQLITE}\n{self.GRANTED}",
            DENY_RESULT=f"{self.VECTORS}\n{self.DENIED}",
        )

    def test_device_suite_runs_once_and_records_combined_counts(self) -> None:
        counts_file = self.root / "gate-counts"

        result = self.run_app(BAUKIT_GATE_COUNTS=str(counts_file))

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(self.SQLITE, result.stdout)
        self.assertIn(self.GRANTED, result.stdout)
        self.assertIn(self.DENIED, result.stdout)
        self.assertIn("288 total", result.stdout)
        events = self.events.read_text(encoding="utf-8")
        self.assertEqual(events.count("xcodebuild "), 1)
        self.assertRegex(events, r"(?s)ANSWER=Allow .*simctl erase TEST-UDID.*ANSWER=Don.t Allow ")
        self.assertEqual(
            counts_file.read_text(encoding="utf-8").splitlines(),
            [
                "checked 46 SQLite conformance cases",
                "checked 152 Hermes zoned-time vectors",
                "checked 88 Hermes notification-plan vectors",
                "checked 2 notification permission modes",
            ],
        )
        self.assert_stopped()

    def test_device_suite_fails_when_sqlite_marker_is_missing(self) -> None:
        result = self.run_app(ALLOW_RESULT=f"{self.VECTORS}\n{self.GRANTED}")

        self.assertEqual(result.returncode, 1)
        self.assertIn("BAUKIT_SQLITE_CONFORMANCE_PASS", result.stderr)
        self.assert_stopped()

    def test_device_suite_fails_on_device_fail_marker(self) -> None:
        result = self.run_app(ALLOW_RESULT="BAUKIT_DEVICE_CONFORMANCE_FAIL sqlite transaction")

        self.assertEqual(result.returncode, 1)
        self.assertIn("sqlite transaction", result.stderr)
        self.assert_stopped()

    def test_prebuilt_flags_derived_data_and_ccache_wiring(self) -> None:
        custom_derived = self.root / "custom-derived"
        custom_ccache_dir = self.root / "ccache-store"
        self.tool("ccache", "exit 0")

        result = self.run_app(
            BAUKIT_IOS_DERIVED_DATA=str(custom_derived),
            CCACHE_DIR=str(custom_ccache_dir),
        )

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertIn("pod-env PREBUILT=1 RN_DEP=1", events)
        self.assertIn(
            f"xcodebuild-env PREBUILT=1 RN_DEP=1 CCACHE_DIR={custom_ccache_dir}",
            events,
        )
        self.assertIn(f"-derivedDataPath {custom_derived}", events)
        self.assertIn(
            f"simctl install TEST-UDID {custom_derived}"
            "/Build/Products/Debug-iphonesimulator/Conformance.app",
            events,
        )
        self.assertIn(f"CC={self.artifacts}/ccache-wrappers/cc", events)
        self.assertIn(f"CXX={self.artifacts}/ccache-wrappers/cxx", events)
        self.assertIn("COMPILER_INDEX_STORE_ENABLE=NO", events)
        self.assertIn("exec ccache clang", (self.artifacts / "ccache-wrappers/cc").read_text())
        self.assertIn("exec ccache clang++", (self.artifacts / "ccache-wrappers/cxx").read_text())

    def test_no_ccache_and_prebuilt_overrides_are_honored(self) -> None:
        self.tool("ccache", "exit 0")

        result = self.run_app(
            BAUKIT_NO_CCACHE="1",
            RCT_USE_PREBUILT_RNCORE="0",
            RCT_USE_RN_DEP="0",
        )

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertIn("pod-env PREBUILT=0 RN_DEP=0", events)
        self.assertIn("xcodebuild-env PREBUILT=0 RN_DEP=0", events)
        self.assertNotIn("ccache-wrappers", events)
        self.assertNotIn("COMPILER_INDEX_STORE_ENABLE=NO", events)


class Bash32CompatibilityTest(unittest.TestCase):
    """Audits macOS iOS shell scripts so they run under stock /bin/bash (Bash 3.2)."""

    BASH4_PATTERNS = (
        (r"\bdeclare\s+-[a-zA-Z]*[An]", "associative array or nameref"),
        (r"\blocal\s+-[a-zA-Z]*[An]", "local associative array or nameref"),
        (r"\b(?:mapfile|readarray)\b", "mapfile/readarray"),
        (r"\$\{[^}]+(?:,,|\^\^|@[A-Z])\}", "Bash 4+ parameter expansion"),
        (r"\|&", "Bash 4+ pipe stderr operator"),
        (r"\bwait\s+-n\b", "Bash 4.3+ wait -n"),
        (r"\bcoproc\b", "Bash 4+ coproc"),
        (r"MINIMUM_BASH_MAJOR|brew install bash", "Bash 5 Homebrew requirement"),
    )

    IOS_SCRIPTS = (
        REPOSITORY / "scripts/expo-conformance.sh",
        REPOSITORY / "scripts/expo-ios-conformance.sh",
        REPOSITORY / "examples/expo-device-conformance/scripts/run-ios.sh",
        REPOSITORY / "templates/mobile/mobile/scripts/qa/build-ios.sh",
    )

    def test_ios_scripts_contain_no_bash4_constructs_or_bash5_gate(self) -> None:
        for script in self.IOS_SCRIPTS:
            content = script.read_text(encoding="utf-8")
            for pattern, label in self.BASH4_PATTERNS:
                with self.subTest(script=script.name, check=label):
                    self.assertIsNone(
                        re.search(pattern, content),
                        f"{script} matched disallowed Bash 4+ construct ({label})",
                    )


class TemplateBuildIosTest(unittest.TestCase):
    """Tests rendered templates/mobile/mobile/scripts/qa/build-ios.sh directly."""

    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.mobile = self.root / "mobile"
        self.scripts = self.mobile / "scripts/qa"
        self.scripts.mkdir(parents=True)
        (self.mobile / "scripts/check-data-protection.mjs").write_text("", encoding="utf-8")
        (self.mobile / "app.json").write_text('{"expo": {"name": "SampleApp"}}', encoding="utf-8")
        self.tools = self.root / "tools"
        self.tools.mkdir()
        self.events = self.root / "events"
        self.events.touch()
        self.render_script()
        self.tool("uname", '[[ "$1" == -m ]] && echo arm64 || echo Darwin')
        self.tool("corepack", "exit 0")
        self.tool("node", "exit 0")
        self.tool(
            "pod",
            "printf 'pod-env PREBUILT=%s RN_DEP=%s\\n' "
            '"${RCT_USE_PREBUILT_RNCORE:-}" "${RCT_USE_RN_DEP:-}" >> "$EVENTS"',
        )
        self.tool(
            "xcodebuild",
            r"""
printf 'xcodebuild %s\n' "$*" >> "$EVENTS"
printf 'xcodebuild-env FORCE_BUNDLING=%s PREBUILT=%s RN_DEP=%s NODE_ENV=%s\n' \
  "${FORCE_BUNDLING:-}" "${RCT_USE_PREBUILT_RNCORE:-}" \
  "${RCT_USE_RN_DEP:-}" "${NODE_ENV:-}" >> "$EVENTS"
config=Debug
derived="$PWD/ios-build"
while [[ $# -gt 0 ]]; do
  case "$1" in
    -configuration) config="$2"; shift 2 ;;
    -derivedDataPath) derived="$2"; shift 2 ;;
    *) shift ;;
  esac
done
mkdir -p "$derived/Build/Products/${config}-iphonesimulator/SampleApp.app"
""",
        )
        expo_bin = self.mobile / "node_modules/.bin/expo"
        expo_bin.parent.mkdir(parents=True)
        expo_bin.write_text(
            '#!/usr/bin/env bash\nmkdir -p "$PWD/ios/SampleApp.xcworkspace"\n',
            encoding="utf-8",
        )
        expo_bin.chmod(0o755)
        self.environment = {
            "PATH": f"{self.tools}{os.pathsep}{os.environ['PATH']}",
            "HOME": str(self.root),
            "EVENTS": str(self.events),
        }

    def render_script(self, backend: bool = True) -> None:
        raw = (TEMPLATES / "scripts/qa/build-ios.sh").read_text(encoding="utf-8")
        source = render(raw, backend)
        target = self.scripts / "build-ios.sh"
        target.write_text(source, encoding="utf-8")
        target.chmod(0o755)

    def tool(self, name: str, body: str) -> None:
        path = self.tools / name
        path.write_text(f"#!/usr/bin/env bash\n{body}\n", encoding="utf-8")
        path.chmod(0o755)

    def run_build(self, **extra: str) -> subprocess.CompletedProcess[str]:
        env = {k: v for k, v in self.environment.items()}
        for key in (
            "BAUKIT_QA_IOS_CONFIGURATION",
            "BAUKIT_IOS_DERIVED_DATA",
            "BAUKIT_NO_CCACHE",
            "RCT_USE_PREBUILT_RNCORE",
            "RCT_USE_RN_DEP",
            "FORCE_BUNDLING",
        ):
            env.pop(key, None)
        env.update(extra)
        return run_process(
            ["bash", str(self.scripts / "build-ios.sh")],
            env=env,
            text=True,
            capture_output=True,
            check=False,
        )

    def test_defaults_to_debug_with_embedded_bundle_and_prebuilt_rn(self) -> None:
        result = self.run_build(BAUKIT_NO_CCACHE="1")

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertIn("pod-env PREBUILT=1 RN_DEP=1", events)
        self.assertIn(
            "xcodebuild-env FORCE_BUNDLING=1 PREBUILT=1 RN_DEP=1 NODE_ENV=production",
            events,
        )
        self.assertIn("-configuration Debug -sdk iphonesimulator", events)
        self.assertIn("FORCE_BUNDLING=1", events)
        app_path = (self.mobile / ".qa/ios-app").read_text(encoding="utf-8").strip()
        self.assertEqual(
            app_path,
            f"{self.mobile}/ios-build/Build/Products/Debug-iphonesimulator/SampleApp.app",
        )

    def test_release_override_builds_release_without_force_bundling(self) -> None:
        result = self.run_build(BAUKIT_QA_IOS_CONFIGURATION="Release", BAUKIT_NO_CCACHE="1")

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertIn(
            "xcodebuild-env FORCE_BUNDLING= PREBUILT=1 RN_DEP=1 NODE_ENV=production",
            events,
        )
        self.assertIn("-configuration Release -sdk iphonesimulator", events)
        self.assertNotIn("FORCE_BUNDLING=1", events)
        app_path = (self.mobile / ".qa/ios-app").read_text(encoding="utf-8").strip()
        self.assertEqual(
            app_path,
            f"{self.mobile}/ios-build/Build/Products/Release-iphonesimulator/SampleApp.app",
        )

    def test_invalid_configuration_fails_with_exit_2(self) -> None:
        result = self.run_build(BAUKIT_QA_IOS_CONFIGURATION="Staging")

        self.assertEqual(result.returncode, 2)
        self.assertIn("must be Debug or Release", result.stderr)
        self.assertEqual(self.events.read_text(encoding="utf-8"), "")

    def test_derived_data_and_ccache_wiring(self) -> None:
        derived = self.root / "shared-derived"
        self.tool("ccache", "exit 0")

        result = self.run_build(BAUKIT_IOS_DERIVED_DATA=str(derived))

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertIn(f"-derivedDataPath {derived}", events)
        self.assertIn(f"CC={self.mobile}/.qa/ccache-wrappers/cc", events)
        self.assertIn(f"CXX={self.mobile}/.qa/ccache-wrappers/cxx", events)
        self.assertIn("COMPILER_INDEX_STORE_ENABLE=NO", events)
        app_path = (self.mobile / ".qa/ios-app").read_text(encoding="utf-8").strip()
        self.assertEqual(
            app_path,
            f"{derived}/Build/Products/Debug-iphonesimulator/SampleApp.app",
        )

    def test_no_ccache_disables_ccache_wrappers(self) -> None:
        self.tool("ccache", "exit 0")

        result = self.run_build(BAUKIT_NO_CCACHE="1")

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertNotIn("ccache-wrappers", events)
        self.assertNotIn("COMPILER_INDEX_STORE_ENABLE=NO", events)


if __name__ == "__main__":
    unittest.main()
