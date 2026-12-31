from __future__ import annotations

import json
import os
import plistlib
import re
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

import yaml
from expo_ios_keyboard_probe import SAMPLE_MARKER
from process_runner import run_process, start_process
from test_android_qa import TEMPLATES, render

REPOSITORY = Path(__file__).resolve().parents[1]
QA_SCRIPTS = "templates/mobile/mobile/scripts/qa"
RUN_TIMEOUT_SECONDS = 60
XCODEBUILD_STATUS = 65
EXPECTED_CCACHE_SLOPPINESS = (
    "clang_index_store,file_stat_matches,include_file_ctime,include_file_mtime,"
    "ivfsoverlay,pch_defines,modules,system_headers,time_macros"
)

XCRUN = r"""
shift
printf 'simctl %s\n' "$*" >> "$EVENTS"
container="$STATE/container"
case "$1" in
  create) echo TEST-UDID ;;
  install) mkdir -p "$container/Documents" ;;
  uninstall|erase) rm -rf "$container" ;;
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
    while kill -0 "$TEST_RUNNER_PID"; do sleep 0.1; done &
    echo "$!" > "$STATE/metro"
    wait
    ;;
esac
"""

XCODEBUILD = r"""
printf 'xcodebuild %s\n' "$*" >> "$EVENTS"
printf '%s %s %s %s %s %s %s %s %s %s %s\n' \
  "xcodebuild-env PREBUILT=${RCT_USE_PREBUILT_RNCORE:-}" \
  "RN_DEP=${RCT_USE_RN_DEP:-}" \
  "EXPO_PRECOMPILED=${EXPO_USE_PRECOMPILED_MODULES:-}" \
  "USE_CCACHE=${USE_CCACHE:-}" \
  "CCACHE_DIR=${CCACHE_DIR:-}" \
  "CCACHE_BASEDIR=${CCACHE_BASEDIR:-}" \
  "CCACHE_MAXSIZE=${CCACHE_MAXSIZE:-}" \
  "CCACHE_DEPEND=${CCACHE_DEPEND:-}" \
  "CCACHE_FILECLONE=${CCACHE_FILECLONE:-}" \
  "CCACHE_INODECACHE=${CCACHE_INODECACHE:-}" \
  "CCACHE_SLOPPINESS=${CCACHE_SLOPPINESS:-}" >> "$EVENTS"
[[ -z "${BUILD_STATUS:-}" ]] || exit "$BUILD_STATUS"
while [[ "$1" != -derivedDataPath ]]; do shift; done
app_dir="$2/Build/Products/Debug-iphonesimulator/Conformance.app"
mkdir -p "$app_dir"
printf '<plist/>\n' > "$app_dir/Info.plist"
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
if [[ "$*" == "test --help" ]]; then
  if [[ -z "${MAESTRO_NO_REINSTALL_UNSUPPORTED:-}" ]]; then
    echo "  --no-reinstall-driver   Reuse the installed XCTest driver"
  fi
  exit 0
fi
printf 'maestro %s\n' "$*" >> "$EVENTS"
if ((${MAESTRO_DRIVER_STARTUP_TIMEOUT:-120000} < ${DRIVER_START_MILLISECONDS:-0})); then
  echo "iOS driver not ready in time" >&2
  exit 1
fi
flow_log="$(sed -E 's/.*--debug-output ([^ ]+).*/\1/' <<< "$*")/.maestro/tests/2026-12-13_062758"
mkdir -p "$flow_log"
runs="$(grep -c '^maestro ' "$EVENTS")"
die_this_run=0
if ((runs <= ${DRIVER_DEATHS:-0})); then
  die_this_run=1
fi
if [[ -n "${DEATH_ON_RUN:-}" && "$runs" == "${DEATH_ON_RUN}" ]]; then
  die_this_run=1
fi
taps="${PROMPT_TAPS:-1}"
((die_this_run == 0)) || taps="${TAPS_BEFORE_DEATH:-0}"
for ((tap = 0; tap < taps; tap++)); do
  echo "06:29:22.959 [ INFO] maestro.Maestro.screenshotBasedTap: Try tapping at (127, 529) using" \
    >> "$flow_log/maestro.log"
done
if ((die_this_run != 0)); then
  echo "20:01:14.030 [ERROR] Transport unreachable while processing takeScreenshot, latching" \
    >> "$flow_log/maestro.log"
  echo "<unknown>:0: error: -[driver testHttpServer] : Failed to get a screenshot" \
    > "$flow_log/xctest_runner_1.log"
  echo "20:01:14.031 [ERROR] Device unreachable while processing deviceInfo command" \
    >> "$flow_log/maestro.log"
  exit 1
fi
case "$*" in
  *"ANSWER=Allow "*) start-app "$ALLOW_RESULT" ;;
  *"ANSWER=Don.t Allow "*) start-app "$DENY_RESULT" ;;
  *"ANSWER=dialogs "*)
    echo "link $(cat "$STATE/container/Documents/conformance-link.txt")" >> "$EVENTS"
    [[ -z "${DIALOGS_FAIL:-}" ]] || exit 1
    ;;
  *"ANSWER=keyboard-"*)
    echo "link $(cat "$STATE/container/Documents/conformance-link.txt")" >> "$EVENTS"
    [[ "$*" == *keyboard-on* ]] && start-app "$KEYBOARD_ON" || start-app "$KEYBOARD_OFF"
    ;;
esac
[[ -z "${PROMPT_MISSING:-}" ]] || exit 1
"""


def recording(is_wrapped: bool, returns_on_typing: bool = True) -> str:
    """What the probe page writes: a keyboard at 539 and a field that grows by 20 per line."""
    grown, focused, next_line = (
        (616 + above + height + 48 - 539 if is_wrapped else 0)
        for above, height in ((0, 108), (0, 48), (192, 128))
    )
    steps = (
        (0, 0, 0, 0, focused),
        (3, 0, 0, 0, grown),
        (3, 0, 1, 0, grown + 192 if is_wrapped else 0),
        (3, 0, 1, 2, 0),
        (3, 1, 1, 2, grown + 192 if is_wrapped and returns_on_typing else 0),
        (4, 1, 1, 2, next_line),
    )
    lines = []
    for number, (added, characters, blocks, drags, offset) in enumerate(steps):
        row, top = 136 + 192 * blocks - offset, 616 + 192 * blocks - offset
        bottom = top + 48 + 20 * added
        sample = {
            "ms": number * 1000,
            "lines": added,
            "characters": characters,
            "blocks": blocks,
            "drags": drags,
            "offset": offset,
            "keyboardTop": 539,
            "field": [top, bottom],
            "submit": [bottom, bottom + 48],
            "firstRow": [row, row + 48],
        }
        lines.append(SAMPLE_MARKER + json.dumps(sample))
    return "\n".join(lines)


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
        self.copy("scripts/expo_ios_keyboard_probe.py")
        self.copy(f"{QA_SCRIPTS}/ios-app-crashes.py")
        self.copy(f"{QA_SCRIPTS}/maestro-dead-driver.py")
        self.copy(f"{QA_SCRIPTS}/install-maestro.sh")
        self.run_script = self.copy(f"examples/{self.example}/scripts/run-ios.sh")
        self.artifacts = self.root / "examples" / self.example / "artifacts"
        self.tools = self.root / "tools"
        self.tools.mkdir()
        self.tool("uname", '[[ "$1" == -m ]] && echo arm64 || echo Darwin')
        self.tool(
            "pod",
            "printf 'pod-env PREBUILT=%s RN_DEP=%s EXPO_PRECOMPILED=%s USE_CCACHE=%s\\n' "
            '"${RCT_USE_PREBUILT_RNCORE:-}" "${RCT_USE_RN_DEP:-}" '
            '"${EXPO_USE_PRECOMPILED_MODULES:-}" "${USE_CCACHE:-}" >> "$EVENTS"',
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
            "TEST_RUNNER_PID": str(os.getpid()),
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

    def assert_simulator_cleaned_up(self) -> None:
        self.assertEqual(
            self.events.read_text(encoding="utf-8").splitlines()[-2:],
            ["simctl shutdown TEST-UDID", "simctl delete TEST-UDID"],
        )

    def assert_stopped(self) -> None:
        self.assert_simulator_cleaned_up()
        metro = int((self.state / "metro").read_text(encoding="utf-8"))
        deadline = time.monotonic() + 5
        while is_running(metro) and time.monotonic() < deadline:
            time.sleep(0.05)
        self.assertFalse(is_running(metro), "Metro still runs")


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
            KEYBOARD_ON=recording(is_wrapped=True),
            KEYBOARD_OFF=recording(is_wrapped=False),
        )

    def maestro_runs(self, answer: str) -> int:
        return self.events.read_text(encoding="utf-8").count(f"ANSWER={answer} ")

    def maestro_lines(self) -> list[str]:
        return [
            line
            for line in self.events.read_text(encoding="utf-8").splitlines()
            if line.startswith("maestro ")
        ]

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
        self.assertNotIn("simctl erase TEST-UDID", events)
        self.assertRegex(
            events,
            r"(?s)ANSWER=Allow .*"
            r"simctl terminate TEST-UDID dev\.baukit\.deviceconformance\n"
            r"simctl uninstall TEST-UDID dev\.baukit\.deviceconformance\n"
            r"simctl spawn TEST-UDID launchctl kickstart -k system/com\.apple\.usernoted\n"
            r"simctl install TEST-UDID .*ANSWER=Don\.t Allow ",
        )
        maestro_calls = self.maestro_lines()
        self.assertEqual(
            [("--no-reinstall-driver" in call) for call in maestro_calls], [False] + 4 * [True]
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
        self.assert_stopped()

    def test_the_dialogs_run_first_and_the_keyboard_group_without_and_with_the_wrapper(
        self,
    ) -> None:
        result = self.run_app()

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertEqual(
            re.findall(r"^link (.*)$", events, re.MULTILINE),
            [
                "baukit-conformance://dialogs",
                "baukit-conformance://keyboard/group/off",
                "baukit-conformance://keyboard/group/on",
            ],
        )
        self.assertRegex(result.stdout, r"focused: field .* under the keyboard at 539\.0")
        self.assertEqual(result.stdout.count("typed: ok"), 1)
        self.assert_stopped()

    def test_dialogs_that_fail_the_flow_fail_the_run_after_the_keyboard_group(self) -> None:
        result = self.run_app(DIALOGS_FAIL="1")

        self.assertEqual(result.returncode, 1)
        self.assertIn("The dialogs did not open and close as expected", result.stderr)
        self.assertEqual(self.maestro_runs("dialogs"), 1)
        self.assertIn("iOS keyboard group on:", result.stdout)
        self.assert_stopped()

    def test_a_page_that_stays_away_from_typing_fails_with_the_numbers_of_both_runs(self) -> None:
        result = self.run_app(KEYBOARD_ON=recording(is_wrapped=True, returns_on_typing=False))

        self.assertEqual(result.returncode, 1)
        self.assertIn("iOS keyboard group on: typed: field 808.0 to 916.0 lies", result.stderr)
        self.assertIn("iOS keyboard group off:", result.stdout)
        self.assert_stopped()

    def test_a_check_that_passes_without_the_wrapper_fails_after_both_runs(self) -> None:
        result = self.run_app(KEYBOARD_OFF=recording(is_wrapped=True))

        self.assertEqual(result.returncode, 1)
        for name in ("focused", "grown", "added-above", "typed", "next-line"):
            self.assertIn(f"{name} passes without the wrapper", result.stderr)
        self.assertIn("iOS keyboard group on:", result.stdout)

    def test_a_keyboard_flow_that_stops_halfway_names_the_missing_steps(self) -> None:
        half = "\n".join(recording(is_wrapped=True).splitlines()[:3])

        result = self.run_app(KEYBOARD_ON=half)

        self.assertEqual(result.returncode, 1)
        self.assertIn("nothing was recorded for scrolled-by-hand, typed, next-line", result.stderr)
        self.assertIn("the last of 3 samples: keyboard at 539.0, field 383.0", result.stderr)

    def test_a_driver_that_dies_in_the_keyboard_flow_gets_a_new_one(self) -> None:
        result = self.run_app(DEATH_ON_RUN="4", TAPS_BEFORE_DEATH="2")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("driver died in the flow keyboard-off", result.stderr)
        self.assertEqual(self.maestro_runs("keyboard-off"), 2)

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

    def test_a_result_without_the_marker_times_out(self) -> None:
        result = self.run_app(ALLOW_RESULT="something else")

        self.assertEqual(result.returncode, 1)
        self.assertIn("Timed out waiting for:", result.stderr)
        self.assert_stopped()

    def test_no_result_times_out_and_an_earlier_one_does_not_count(self) -> None:
        earlier = self.state / "container/Documents/conformance-result.txt"
        earlier.parent.mkdir(parents=True)
        earlier.write_text(f"{self.VECTORS}\n{self.SQLITE}\n{self.GRANTED}", encoding="utf-8")

        result = self.run_app(ALLOW_RESULT="")

        self.assertEqual(result.returncode, 1)
        self.assertIn("Timed out waiting for:", result.stderr)
        self.assert_stopped()

    def test_a_crash_fails_even_after_a_pass_and_keeps_the_report(self) -> None:
        for allow_result in ("", f"{self.VECTORS}\n{self.SQLITE}\n{self.GRANTED}"):
            with self.subTest(allow_result=allow_result):
                result = self.run_app(
                    ALLOW_RESULT=allow_result, CRASH_BUNDLE="dev.baukit.deviceconformance"
                )

                self.assertEqual(result.returncode, 1)
                self.assertIn("dev.baukit.deviceconformance crashed", result.stderr)
                self.assertNotIn("Timed out", result.stderr)
                self.assertTrue((self.artifacts / "app.ips").is_file())
                self.assert_stopped()

    def test_a_failed_build_keeps_its_status_and_cleans_up_the_simulator(self) -> None:
        result = self.run_app(BUILD_STATUS=str(XCODEBUILD_STATUS))

        self.assertEqual(result.returncode, XCODEBUILD_STATUS)
        events = self.events.read_text(encoding="utf-8")
        self.assertIn("simctl boot TEST-UDID", events)
        self.assertNotIn("simctl bootstatus", events)
        self.assertNotIn("simctl install", events)
        self.assert_simulator_cleaned_up()

    def test_the_bundle_is_ready_before_the_simulator_installs_while_boot_overlaps_build(
        self,
    ) -> None:
        result = self.run_app()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertRegex(
            self.events.read_text(encoding="utf-8"),
            r"(?s)simctl create .*\n"
            r"simctl boot TEST-UDID\n.*"
            r"xcodebuild .*"
            r"bundle for dev\.baukit\.deviceconformance\n"
            r"simctl bootstatus TEST-UDID -b\n"
            r"simctl install TEST-UDID ",
        )

    def test_a_bundle_that_does_not_build_fails_and_cleans_up_the_simulator(self) -> None:
        result = self.run_app(BUNDLE_BROKEN="1")

        self.assertEqual(result.returncode, 1)
        self.assertIn("Metro did not build the app's JavaScript", result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertNotIn("simctl bootstatus", events)
        self.assertNotIn("simctl install", events)
        self.assert_stopped()

    def test_a_foreign_server_on_the_metro_port_fails(self) -> None:
        result = self.run_app(PORT_IN_USE="1")

        self.assertEqual(result.returncode, 1)
        self.assertIn("Port 8081 is in use", result.stderr)
        self.assertFalse((self.state / "metro").exists())
        self.assert_simulator_cleaned_up()

    def test_a_terminated_run_stops_metro_and_the_simulator(self) -> None:
        environment = {
            **self.environment,
            "ALLOW_RESULT": "",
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
        while "maestro " not in self.events.read_text(encoding="utf-8"):
            self.assertLess(time.monotonic(), deadline, "the app never started")
            time.sleep(0.05)

        process.terminate()

        self.assertNotEqual(process.wait(RUN_TIMEOUT_SECONDS), 0)
        self.assert_stopped()

    def test_linux_is_a_failure_and_never_a_pass(self) -> None:
        self.tool("uname", "echo Linux")

        result = self.run_app()

        self.assertEqual(result.returncode, 1)
        self.assertIn("requires macOS", result.stderr)

    def test_a_vector_mismatch_fails(self) -> None:
        mismatch = "BAUKIT_DEVICE_CONFORMANCE_FAIL 1 vector(s) disagree"

        result = self.run_app(ALLOW_RESULT=mismatch)

        self.assertEqual(result.returncode, 1)
        self.assertIn(mismatch, result.stderr)
        self.assert_stopped()

    def test_a_granted_result_after_the_denial_fails(self) -> None:
        result = self.run_app(DENY_RESULT=f"{self.VECTORS}\n{self.GRANTED}")

        self.assertEqual(result.returncode, 1)
        self.assertIn("BAUKIT_NOTIFICATIONS_DENIED_PASS", result.stderr)
        self.assert_stopped()

    def test_a_prompt_that_never_appears_fails_with_the_text_of_the_app(self) -> None:
        mismatch = "BAUKIT_DEVICE_CONFORMANCE_FAIL 1 vector(s) disagree"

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

    def test_the_flow_leaves_ending_the_app_to_the_script(self) -> None:
        flow = REPOSITORY / f"examples/{self.example}/maestro/answer-prompt.yaml"
        _, steps = yaml.safe_load_all(flow.read_text(encoding="utf-8"))
        launches = [step["launchApp"] for step in steps if "launchApp" in step]
        self.assertEqual([launch.get("stopApp") for launch in launches], [False])

    def test_a_driver_that_died_before_any_tap_gets_one_more_run(self) -> None:
        result = self.run_app(DRIVER_DEATHS="1")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("driver died before a tap on 'Allow'", result.stderr)
        self.assertIn("during takeScreenshot", result.stderr)
        self.assertIn("Failed to get a screenshot", result.stderr)
        self.assertEqual(self.maestro_runs("Allow"), 2)
        self.assertEqual(self.maestro_runs("Don.t Allow"), 1)
        self.assertRegex(
            self.events.read_text(encoding="utf-8"),
            r"(?s)ANSWER=Allow .*simctl erase TEST-UDID.*ANSWER=Allow ",
        )

    def test_warm_driver_death_on_second_run_recovers_without_no_reinstall_driver(self) -> None:
        result = self.run_app(DEATH_ON_RUN="2")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("driver died before a tap on 'Don.t Allow'", result.stderr)
        maestro_calls = self.maestro_lines()
        expected_calls = 6
        self.assertEqual(len(maestro_calls), expected_calls)
        self.assertNotIn("--no-reinstall-driver", maestro_calls[0])
        self.assertIn("--no-reinstall-driver", maestro_calls[1])
        self.assertNotIn("--no-reinstall-driver", maestro_calls[2])
        self.assertRegex(
            self.events.read_text(encoding="utf-8"),
            r"(?s)--no-reinstall-driver.*simctl erase TEST-UDID.*ANSWER=Don\.t Allow ",
        )
        self.assert_stopped()

    def test_no_reinstall_driver_is_omitted_when_maestro_lacks_the_flag(self) -> None:
        result = self.run_app(MAESTRO_NO_REINSTALL_UNSUPPORTED="1")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("--no-reinstall-driver", self.events.read_text(encoding="utf-8"))
        self.assert_stopped()

    def test_fast_reset_clears_section_info_plist_entry_for_the_app(self) -> None:
        plist_path = (
            self.root
            / "Library/Developer/CoreSimulator/Devices/TEST-UDID"
            / "data/Library/BulletinBoard/SectionInfo.plist"
        )
        plist_path.parent.mkdir(parents=True)
        plist_path.write_bytes(
            plistlib.dumps(
                {
                    "dev.baukit.deviceconformance": {"allowsNotifications": True},
                    "com.apple.mobilesafari": {"allowsNotifications": False},
                },
                fmt=plistlib.FMT_BINARY,
            )
        )

        result = self.run_app()

        self.assertEqual(result.returncode, 0, result.stderr)
        updated = plistlib.loads(plist_path.read_bytes())
        self.assertNotIn("dev.baukit.deviceconformance", updated)
        self.assertIn("com.apple.mobilesafari", updated)
        self.assertNotIn("simctl erase TEST-UDID", self.events.read_text(encoding="utf-8"))
        self.assert_stopped()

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
        self.assertIn(self.DENIED, result.stdout)

    def test_another_maestro_version_fails_before_the_build(self) -> None:
        result = self.run_app(MAESTRO_VERSION="1.0.0")

        self.assertEqual(result.returncode, 1)
        self.assertIn("is required (found 1.0.0)", result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertNotIn("corepack", events)
        self.assertNotIn("simctl", events)

    def test_prebuilt_app_fast_path_skips_prebuild_pods_and_xcodebuild(self) -> None:
        prebuilt = self.root / "cached-apps/Conformance.app"
        prebuilt.mkdir(parents=True)
        (prebuilt / "Info.plist").write_text("<plist/>\n", encoding="utf-8")

        result = self.run_app(BAUKIT_IOS_PREBUILT_APP=str(prebuilt))

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertIn("install --frozen-lockfile", events)
        self.assertIn("run typecheck", events)
        self.assertNotIn("expo prebuild", events)
        self.assertNotIn("pod-env", events)
        self.assertNotIn("xcodebuild ", events)
        self.assertIn(f"simctl install TEST-UDID {prebuilt}", events)
        self.assert_stopped()

    def test_save_app_to_copies_built_app_for_subsequent_prebuilt_reuse(self) -> None:
        saved_app = self.root / "app-cache/Conformance.app"
        saved_app.mkdir(parents=True)
        stale_file = saved_app / "stale.txt"
        stale_file.write_text("old", encoding="utf-8")

        first = self.run_app(
            BAUKIT_IOS_PREBUILT_APP=str(saved_app),
            BAUKIT_IOS_SAVE_APP_TO=str(saved_app),
        )

        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertFalse(stale_file.exists())
        self.assertTrue((saved_app / "Info.plist").is_file())
        self.assertEqual(self.events.read_text(encoding="utf-8").count("xcodebuild "), 1)

        self.events.write_text("", encoding="utf-8")
        second = self.run_app(
            BAUKIT_IOS_PREBUILT_APP=str(saved_app),
            BAUKIT_IOS_SAVE_APP_TO=str(saved_app),
        )

        self.assertEqual(second.returncode, 0, second.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertNotIn("xcodebuild ", events)
        self.assertNotIn("expo prebuild", events)
        self.assertNotIn("pod-env", events)
        self.assertIn(f"simctl install TEST-UDID {saved_app}", events)
        self.assertTrue((saved_app / "Info.plist").is_file())
        self.assert_stopped()

    def test_prebuilt_flags_derived_data_and_ccache_wiring(self) -> None:
        custom_derived = self.root / "custom-derived"
        custom_ccache_dir = self.root / "ccache-store"
        self.tool("ccache", 'printf "ccache %s\\n" "$*" >> "$EVENTS"')

        result = self.run_app(
            BAUKIT_IOS_DERIVED_DATA=str(custom_derived),
            CCACHE_DIR=str(custom_ccache_dir),
        )

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertIn("pod-env PREBUILT=1 RN_DEP=1 EXPO_PRECOMPILED=1 USE_CCACHE=1", events)
        self.assertIn(
            f"xcodebuild-env PREBUILT=1 RN_DEP=1 EXPO_PRECOMPILED=1 USE_CCACHE=1 "
            f"CCACHE_DIR={custom_ccache_dir} CCACHE_BASEDIR={self.root} CCACHE_MAXSIZE=1G "
            f"CCACHE_DEPEND=1 CCACHE_FILECLONE=1 CCACHE_INODECACHE=1 "
            f"CCACHE_SLOPPINESS={EXPECTED_CCACHE_SLOPPINESS}",
            events,
        )
        self.assertIn(f"-derivedDataPath {custom_derived}", events)
        self.assertIn("ONLY_ACTIVE_ARCH=YES", events)
        self.assertIn("COMPILER_INDEX_STORE_ENABLE=NO", events)
        self.assertIn("DEBUG_INFORMATION_FORMAT=dwarf", events)
        self.assertIn(
            f"simctl install TEST-UDID {custom_derived}"
            "/Build/Products/Debug-iphonesimulator/Conformance.app",
            events,
        )
        self.assertIn(f"CC={self.artifacts}/ccache-wrappers/cc", events)
        self.assertIn(f"CXX={self.artifacts}/ccache-wrappers/cxx", events)
        self.assertIn("ccache -s", events)
        cc_wrapper = (self.artifacts / "ccache-wrappers/cc").read_text(encoding="utf-8")
        cxx_wrapper = (self.artifacts / "ccache-wrappers/cxx").read_text(encoding="utf-8")
        for wrapper, compiler in ((cc_wrapper, "clang"), (cxx_wrapper, "clang++")):
            self.assertIn(f"exec ccache {compiler}", wrapper)
            self.assertIn("ivfsoverlay", wrapper)
            self.assertIn("export CCACHE_DEPEND=1", wrapper)
            self.assertIn("export CCACHE_FILECLONE=1", wrapper)
            self.assertIn("export CCACHE_INODECACHE=1", wrapper)
            self.assertIn(f"export CCACHE_BASEDIR='{self.root}'", wrapper)
            self.assertIn("export CCACHE_MAXSIZE='1G'", wrapper)

    def test_no_ccache_and_prebuilt_overrides_are_honored(self) -> None:
        self.tool("ccache", 'printf "ccache %s\\n" "$*" >> "$EVENTS"')

        result = self.run_app(
            BAUKIT_NO_CCACHE="1",
            RCT_USE_PREBUILT_RNCORE="0",
            RCT_USE_RN_DEP="0",
            EXPO_USE_PRECOMPILED_MODULES="0",
        )

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertIn("pod-env PREBUILT=0 RN_DEP=0 EXPO_PRECOMPILED=0 USE_CCACHE=", events)
        self.assertIn(
            "xcodebuild-env PREBUILT=0 RN_DEP=0 EXPO_PRECOMPILED=0 USE_CCACHE=",
            events,
        )
        self.assertNotIn("ccache-wrappers", events)
        self.assertNotIn("ccache -s", events)
        self.assertIn("COMPILER_INDEX_STORE_ENABLE=NO", events)
        self.assertIn("ONLY_ACTIVE_ARCH=YES", events)
        self.assertIn("DEBUG_INFORMATION_FORMAT=dwarf", events)

    def test_local_hash_gate_skips_prebuild_and_pod_install_when_unchanged(self) -> None:
        example_root = self.root / "examples" / self.example
        app_json = example_root / "app.json"
        app_json.write_text('{"expo": {"name": "Conformance"}}', encoding="utf-8")
        self.tool(
            "pod",
            r"""
printf 'pod %s\n' "$*" >> "$EVENTS"
mkdir -p "$PWD/Pods"
printf 'PODS: v1\n' > "$PWD/Podfile.lock"
printf 'PODS: v1\n' > "$PWD/Pods/Manifest.lock"
""",
        )

        first = self.run_app(BAUKIT_NO_CCACHE="1")
        self.assertEqual(first.returncode, 0, first.stderr)
        first_events = self.events.read_text(encoding="utf-8")
        self.assertEqual(first_events.count("expo prebuild"), 1)
        self.assertEqual(first_events.count("pod install"), 1)

        self.events.write_text("", encoding="utf-8")
        second = self.run_app(BAUKIT_NO_CCACHE="1")
        self.assertEqual(second.returncode, 0, second.stderr)
        second_events = self.events.read_text(encoding="utf-8")
        self.assertEqual(second_events.count("expo prebuild"), 0)
        self.assertEqual(second_events.count("pod install"), 0)
        self.assertEqual(second_events.count("xcodebuild "), 1)

        (example_root / "ios/Pods/Manifest.lock").write_text("PODS: stale\n", encoding="utf-8")
        self.events.write_text("", encoding="utf-8")
        third = self.run_app(BAUKIT_NO_CCACHE="1")
        self.assertEqual(third.returncode, 0, third.stderr)
        third_events = self.events.read_text(encoding="utf-8")
        self.assertEqual(third_events.count("expo prebuild"), 1)
        self.assertEqual(third_events.count("pod install"), 1)

        self.events.write_text("", encoding="utf-8")
        forced = self.run_app(BAUKIT_NO_CCACHE="1", BAUKIT_IOS_FORCE_PREBUILD="1")
        self.assertEqual(forced.returncode, 0, forced.stderr)
        forced_events = self.events.read_text(encoding="utf-8")
        self.assertEqual(forced_events.count("expo prebuild"), 1)
        self.assertEqual(forced_events.count("pod install"), 1)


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
        for name in ("default-build-variant.py", "build-dependencies.sh", "android-host-lock.py"):
            shutil.copy(TEMPLATES / "scripts/qa" / name, self.scripts)
        self.tool("uname", '[[ "$1" == -m ]] && echo arm64 || echo Darwin')
        self.tool("corepack", "exit 0")
        self.tool("node", 'printf "node %s\\n" "$*" >> "$EVENTS"')
        self.tool(
            "pod",
            "printf 'pod-env PREBUILT=%s RN_DEP=%s EXPO_PRECOMPILED=%s USE_CCACHE=%s\\n' "
            '"${RCT_USE_PREBUILT_RNCORE:-}" "${RCT_USE_RN_DEP:-}" '
            '"${EXPO_USE_PRECOMPILED_MODULES:-}" "${USE_CCACHE:-}" >> "$EVENTS"',
        )
        self.tool(
            "xcodebuild",
            r"""
printf 'xcodebuild %s\n' "$*" >> "$EVENTS"
printf '%s %s %s %s %s %s %s %s %s %s %s %s\n' \
  "xcodebuild-env FORCE_BUNDLING=${FORCE_BUNDLING:-}" \
  "PREBUILT=${RCT_USE_PREBUILT_RNCORE:-}" \
  "RN_DEP=${RCT_USE_RN_DEP:-}" \
  "EXPO_PRECOMPILED=${EXPO_USE_PRECOMPILED_MODULES:-}" \
  "USE_CCACHE=${USE_CCACHE:-}" \
  "NODE_ENV=${NODE_ENV:-}" \
  "CCACHE_BASEDIR=${CCACHE_BASEDIR:-}" \
  "CCACHE_MAXSIZE=${CCACHE_MAXSIZE:-}" \
  "CCACHE_DEPEND=${CCACHE_DEPEND:-}" \
  "CCACHE_FILECLONE=${CCACHE_FILECLONE:-}" \
  "CCACHE_INODECACHE=${CCACHE_INODECACHE:-}" \
  "CCACHE_SLOPPINESS=${CCACHE_SLOPPINESS:-}" >> "$EVENTS"
config=Debug
derived="$PWD/ios-build"
while [[ $# -gt 0 ]]; do
  case "$1" in
    -configuration) config="$2"; shift 2 ;;
    -derivedDataPath) derived="$2"; shift 2 ;;
    *) shift ;;
  esac
done
app="$derived/Build/Products/${config}-iphonesimulator/SampleApp.app"
mkdir -p "$app"
if [[ -n "${SKIP_BUILD_PHASE:-}" ]]; then exit 0; fi
[[ "$config" != Debug ]] || SKIP_BUNDLING=1
if [[ -f "$PWD/ios/.xcode.env.updates" ]]; then . "$PWD/ios/.xcode.env.updates"; fi
if [[ -n "${SKIP_BUNDLING:-}" ]]; then exit 0; fi
if [[ "$config" == Debug && -z "${FORCE_BUNDLING:-}" ]]; then exit 0; fi
printf 'bundle %s\n' "${EXTRA_PACKAGER_ARGS:-}" >> "$EVENTS"
touch "$app/main.jsbundle"
""",
        )
        expo_bin = self.mobile / "node_modules/.bin/expo"
        expo_bin.parent.mkdir(parents=True)
        expo_bin.write_text(
            "#!/usr/bin/env bash\n"
            'printf "expo %s\\n" "$*" >> "$EVENTS"\n'
            'mkdir -p "$PWD/ios/SampleApp.xcworkspace"\n',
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
        env = dict(self.environment)
        for key in (
            "BAUKIT_QA_IOS_CONFIGURATION",
            "BAUKIT_IOS_DERIVED_DATA",
            "BAUKIT_NO_CCACHE",
            "BAUKIT_FORCE_PREBUILD",
            "BAUKIT_IOS_FORCE_PREBUILD",
            "RCT_USE_PREBUILT_RNCORE",
            "RCT_USE_RN_DEP",
            "EXPO_USE_PRECOMPILED_MODULES",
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
        self.assertIn("pod-env PREBUILT=1 RN_DEP=1 EXPO_PRECOMPILED=1 USE_CCACHE=", events)
        self.assertIn(
            "xcodebuild-env FORCE_BUNDLING=1 PREBUILT=1 RN_DEP=1 EXPO_PRECOMPILED=1 "
            "USE_CCACHE= NODE_ENV=production",
            events,
        )
        self.assertIn("-configuration Debug -sdk iphonesimulator", events)
        self.assertIn("FORCE_BUNDLING=1", events)
        self.assertIn("ONLY_ACTIVE_ARCH=YES", events)
        self.assertIn("COMPILER_INDEX_STORE_ENABLE=NO", events)
        self.assertIn("DEBUG_INFORMATION_FORMAT=dwarf", events)
        app_path = (self.mobile / ".qa/ios-app").read_text(encoding="utf-8").strip()
        self.assertEqual(
            app_path,
            f"{self.mobile}/ios-build/Build/Products/Debug-iphonesimulator/SampleApp.app",
        )

    def test_debug_app_embeds_a_production_bundle(self) -> None:
        for attempt in ("fresh prebuild", "reused prebuild"):
            with self.subTest(attempt):
                self.events.write_text("", encoding="utf-8")
                result = self.run_build(BAUKIT_NO_CCACHE="1")

                self.assertEqual(result.returncode, 0, result.stderr)
                events = self.events.read_text(encoding="utf-8")
                self.assertIn("bundle --dev false --minify false\n", events)

    def test_release_after_debug_leaves_the_bundle_arguments_to_react_native(self) -> None:
        self.assertEqual(self.run_build(BAUKIT_NO_CCACHE="1").returncode, 0)
        self.events.write_text("", encoding="utf-8")

        result = self.run_build(BAUKIT_QA_IOS_CONFIGURATION="Release", BAUKIT_NO_CCACHE="1")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("bundle \n", self.events.read_text(encoding="utf-8"))

    def test_build_without_an_embedded_bundle_fails(self) -> None:
        result = self.run_build(BAUKIT_NO_CCACHE="1", SKIP_BUILD_PHASE="1")

        self.assertEqual(result.returncode, 1)
        self.assertIn("main.jsbundle", result.stderr)
        self.assertFalse((self.mobile / ".qa/ios-app").exists())

    def test_release_override_builds_release_without_force_bundling(self) -> None:
        result = self.run_build(BAUKIT_QA_IOS_CONFIGURATION="Release", BAUKIT_NO_CCACHE="1")

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertIn(
            "xcodebuild-env FORCE_BUNDLING= PREBUILT=1 RN_DEP=1 EXPO_PRECOMPILED=1 "
            "USE_CCACHE= NODE_ENV=production",
            events,
        )
        self.assertIn("-configuration Release -sdk iphonesimulator", events)
        self.assertNotIn("FORCE_BUNDLING=1", events)
        self.assertIn("ONLY_ACTIVE_ARCH=YES", events)
        self.assertIn("COMPILER_INDEX_STORE_ENABLE=NO", events)
        self.assertIn("DEBUG_INFORMATION_FORMAT=dwarf", events)
        app_path = (self.mobile / ".qa/ios-app").read_text(encoding="utf-8").strip()
        self.assertEqual(
            app_path,
            f"{self.mobile}/ios-build/Build/Products/Release-iphonesimulator/SampleApp.app",
        )

    def built_configuration(self, **extra: str) -> str:
        result = self.run_build(BAUKIT_NO_CCACHE="1", **extra)
        self.assertEqual(result.returncode, 0, result.stderr)
        app = Path((self.mobile / ".qa/ios-app").read_text(encoding="utf-8").strip())
        self.assertTrue((app / "main.jsbundle").is_file())
        return app.parent.name.removesuffix("-iphonesimulator")

    def test_an_app_with_expo_dev_client_builds_release_unless_told_otherwise(self) -> None:
        manifest = self.mobile / "package.json"
        for field in ("dependencies", "devDependencies"):
            with self.subTest(field=field):
                manifest.write_text(
                    json.dumps({field: {"expo-dev-client": "57.0.0"}}), encoding="utf-8"
                )
                self.assertEqual(self.built_configuration(), "Release")
        self.assertEqual(self.built_configuration(BAUKIT_QA_IOS_CONFIGURATION="Debug"), "Debug")
        manifest.write_text('{"dependencies": {"expo": "57.0.0"}}', encoding="utf-8")
        self.assertEqual(self.built_configuration(), "Debug")

    def test_invalid_configuration_fails_with_exit_2(self) -> None:
        result = self.run_build(BAUKIT_QA_IOS_CONFIGURATION="Staging")

        self.assertEqual(result.returncode, 2)
        self.assertIn("must be Debug or Release", result.stderr)
        self.assertEqual(self.events.read_text(encoding="utf-8"), "")

    def test_derived_data_and_ccache_wiring(self) -> None:
        derived = self.root / "shared-derived"
        self.tool("ccache", 'printf "ccache %s\\n" "$*" >> "$EVENTS"')

        result = self.run_build(BAUKIT_IOS_DERIVED_DATA=str(derived))

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertIn("pod-env PREBUILT=1 RN_DEP=1 EXPO_PRECOMPILED=1 USE_CCACHE=1", events)
        self.assertIn(
            f"xcodebuild-env FORCE_BUNDLING=1 PREBUILT=1 RN_DEP=1 EXPO_PRECOMPILED=1 "
            f"USE_CCACHE=1 NODE_ENV=production CCACHE_BASEDIR={self.root} CCACHE_MAXSIZE=1G "
            f"CCACHE_DEPEND=1 CCACHE_FILECLONE=1 CCACHE_INODECACHE=1 "
            f"CCACHE_SLOPPINESS={EXPECTED_CCACHE_SLOPPINESS}",
            events,
        )
        self.assertIn(f"-derivedDataPath {derived}", events)
        self.assertIn(f"CC={self.mobile}/.qa/ccache-wrappers/cc", events)
        self.assertIn(f"CXX={self.mobile}/.qa/ccache-wrappers/cxx", events)
        self.assertIn("COMPILER_INDEX_STORE_ENABLE=NO", events)
        self.assertIn("ONLY_ACTIVE_ARCH=YES", events)
        self.assertIn("DEBUG_INFORMATION_FORMAT=dwarf", events)
        self.assertIn("ccache -s", events)
        cc_wrapper = (self.mobile / ".qa/ccache-wrappers/cc").read_text(encoding="utf-8")
        cxx_wrapper = (self.mobile / ".qa/ccache-wrappers/cxx").read_text(encoding="utf-8")
        for wrapper, compiler in ((cc_wrapper, "clang"), (cxx_wrapper, "clang++")):
            self.assertIn(f"exec ccache {compiler}", wrapper)
            self.assertIn("ivfsoverlay", wrapper)
            self.assertIn("export CCACHE_DEPEND=1", wrapper)
            self.assertIn("export CCACHE_FILECLONE=1", wrapper)
            self.assertIn("export CCACHE_INODECACHE=1", wrapper)
        app_path = (self.mobile / ".qa/ios-app").read_text(encoding="utf-8").strip()
        self.assertEqual(
            app_path,
            f"{derived}/Build/Products/Debug-iphonesimulator/SampleApp.app",
        )

    def test_no_ccache_disables_ccache_wrappers_but_keeps_xcode_speed_flags(self) -> None:
        self.tool("ccache", 'printf "ccache %s\\n" "$*" >> "$EVENTS"')

        result = self.run_build(BAUKIT_NO_CCACHE="1")

        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text(encoding="utf-8")
        self.assertNotIn("ccache-wrappers", events)
        self.assertNotIn("ccache -s", events)
        self.assertIn("pod-env PREBUILT=1 RN_DEP=1 EXPO_PRECOMPILED=1 USE_CCACHE=", events)
        self.assertIn("COMPILER_INDEX_STORE_ENABLE=NO", events)
        self.assertIn("ONLY_ACTIVE_ARCH=YES", events)
        self.assertIn("DEBUG_INFORMATION_FORMAT=dwarf", events)

    def test_prebuild_hash_skips_prebuild_and_pod_install_when_unchanged(self) -> None:
        self.tool(
            "pod",
            r"""
printf 'pod %s\n' "$*" >> "$EVENTS"
mkdir -p "$PWD/Pods"
printf 'PODS: v1\n' > "$PWD/Podfile.lock"
printf 'PODS: v1\n' > "$PWD/Pods/Manifest.lock"
""",
        )

        module = self.mobile / "modules/custom"
        module.mkdir(parents=True)
        (module / "expo-module.config.json").write_text('{"platforms": ["android"]}\n')

        first = self.run_build(BAUKIT_NO_CCACHE="1")
        self.assertEqual(first.returncode, 0, first.stderr)
        first_events = self.events.read_text(encoding="utf-8")
        self.assertEqual(first_events.count("expo prebuild"), 1)
        self.assertEqual(first_events.count("pod install"), 1)
        self.assertEqual(first_events.count("node scripts/check-data-protection.mjs ios"), 1)

        (module / "android/build").mkdir(parents=True)
        (module / "android/build/module.aar").write_text("compiled\n")
        self.events.write_text("", encoding="utf-8")
        second = self.run_build(BAUKIT_NO_CCACHE="1")
        self.assertEqual(second.returncode, 0, second.stderr)
        second_events = self.events.read_text(encoding="utf-8")
        self.assertEqual(second_events.count("expo prebuild"), 0)
        self.assertEqual(second_events.count("pod install"), 0)
        self.assertEqual(second_events.count("node scripts/check-data-protection.mjs ios"), 1)
        self.assertEqual(second_events.count("xcodebuild "), 1)

        (module / "expo-module.config.json").write_text('{"platforms": ["apple"]}\n')
        self.events.write_text("", encoding="utf-8")
        changed_module = self.run_build(BAUKIT_NO_CCACHE="1")
        self.assertEqual(changed_module.returncode, 0, changed_module.stderr)
        module_events = self.events.read_text(encoding="utf-8")
        self.assertEqual(module_events.count("expo prebuild"), 1)
        self.assertEqual(module_events.count("pod install"), 1)

        (self.mobile / "app.json").write_text(
            '{"expo": {"name": "SampleApp", "version": "2.0.0"}}',
            encoding="utf-8",
        )
        self.events.write_text("", encoding="utf-8")
        changed_input = self.run_build(BAUKIT_NO_CCACHE="1")
        self.assertEqual(changed_input.returncode, 0, changed_input.stderr)
        changed_events = self.events.read_text(encoding="utf-8")
        self.assertEqual(changed_events.count("expo prebuild"), 1)
        self.assertEqual(changed_events.count("pod install"), 1)

        (self.mobile / "ios/Pods/Manifest.lock").write_text("PODS: stale\n", encoding="utf-8")
        self.events.write_text("", encoding="utf-8")
        mismatched_pods = self.run_build(BAUKIT_NO_CCACHE="1")
        self.assertEqual(mismatched_pods.returncode, 0, mismatched_pods.stderr)
        mismatched_events = self.events.read_text(encoding="utf-8")
        self.assertEqual(mismatched_events.count("expo prebuild"), 1)
        self.assertEqual(mismatched_events.count("pod install"), 1)

        self.events.write_text("", encoding="utf-8")
        forced = self.run_build(BAUKIT_NO_CCACHE="1", BAUKIT_FORCE_PREBUILD="1")
        self.assertEqual(forced.returncode, 0, forced.stderr)
        forced_events = self.events.read_text(encoding="utf-8")
        self.assertEqual(forced_events.count("expo prebuild"), 1)
        self.assertEqual(forced_events.count("pod install"), 1)


if __name__ == "__main__":
    unittest.main()
