from __future__ import annotations

import os
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

from process_runner import run_process, start_process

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
[[ -z "${BUILD_STATUS:-}" ]] || exit "$BUILD_STATUS"
while [[ "$1" != -derivedDataPath ]]; do shift; done
mkdir -p "$2/Build/Products/Debug-iphonesimulator/Conformance.app"
"""

CURL = r"""
[[ -n "${PORT_IN_USE:-}" ]] || kill -0 "$(cat "$STATE/metro" 2>/dev/null)" 2>/dev/null || exit 7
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
        self.tool("pod", ":")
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


if __name__ == "__main__":
    unittest.main()
