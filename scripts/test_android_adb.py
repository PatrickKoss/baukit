import contextlib
import importlib.util
import io
import os
import socket
import subprocess
import tempfile
import unittest
from dataclasses import dataclass
from pathlib import Path
from unittest.mock import call, patch

from test_android_qa import free_relay_console_port

SOURCE = Path(__file__).resolve().parents[1] / "templates/mobile/mobile/scripts/qa/android-adb.py"
spec = importlib.util.spec_from_file_location("android_adb", SOURCE)
assert spec is not None and spec.loader is not None
android_adb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(android_adb)


class AndroidAdbTimeoutTest(unittest.TestCase):
    def test_timeout_identifies_the_command_and_returns_124(self):
        command = ["adb", "-s", "emulator-5556", "shell", "echo", "two words"]
        stderr = io.StringIO()
        with (
            patch.dict(android_adb.os.environ, {"BAUKIT_QA_ADB_TIMEOUT_SECONDS": "10"}),
            patch.object(android_adb.sys, "argv", [str(SOURCE), *command]),
            patch.object(
                android_adb.subprocess, "run", side_effect=subprocess.TimeoutExpired(command, 10)
            ),
            contextlib.redirect_stderr(stderr),
        ):
            self.assertEqual(android_adb.main(), 124)
        self.assertEqual(stderr.getvalue(), f"qa: ADB command timed out: {' '.join(command)}\n")

    def test_command_exit_status_is_preserved(self):
        command = ["adb", "devices"]
        with (
            patch.dict(android_adb.os.environ, {"BAUKIT_QA_ADB_TIMEOUT_SECONDS": "10"}),
            patch.object(android_adb.sys, "argv", [str(SOURCE), *command]),
            patch.object(
                android_adb.subprocess, "run", return_value=subprocess.CompletedProcess(command, 7)
            ) as run,
        ):
            self.assertEqual(android_adb.main(), 7)
        run.assert_called_once_with(command, timeout=10, check=False, stdin=subprocess.DEVNULL)


class EmulatorPortTests(unittest.TestCase):
    def require_free(self, console: int, environment: dict[str, str]) -> tuple[int, str]:
        stderr = io.StringIO()
        arguments = [str(SOURCE), "--require-free-ports", str(console), "PORT_SETTING"]
        with (
            patch.dict(android_adb.os.environ, environment),
            patch.object(android_adb.sys, "argv", arguments),
            contextlib.redirect_stderr(stderr),
        ):
            return android_adb.main(), stderr.getvalue()

    def test_a_listening_socket_occupies_its_port_with_and_without_proc(self):
        for proc in ("", "/nonexistent-proc"):
            with self.subTest(proc=proc), socket.socket() as listener:
                listener.bind(("127.0.0.1", 0))
                port = listener.getsockname()[1]
                environment = {"BAUKIT_QA_PROC_ROOT": proc}
                listener.listen()
                status, stderr = self.require_free(port, environment)
                self.assertEqual(status, 1)
                self.assertIn(f"127.0.0.1:{port}, the console port of emulator-{port}", stderr)
                self.assertIn("PORT_SETTING", stderr)


@dataclass(frozen=True)
class Diagnostics:
    stdout: str = ""
    code: int = 0
    timed_out: bool = False
    accepted: str | None = None


class AndroidHealthTests(unittest.TestCase):
    def probe(
        self,
        output="",
        *,
        code=0,
        timeout=False,
        diagnostics=None,
        report=None,
    ):
        stderr = io.StringIO()
        command = [
            "adb",
            "-s",
            "emulator-5556",
            "logcat",
            "-d",
            "-b",
            "events",
            "-s",
            "am_anr",
            "am_crash",
        ]
        dumpsys = ["adb", "-s", "emulator-5556", "shell", "dumpsys", "activity", "lastanr"]
        result = subprocess.CompletedProcess(command, code, stdout=output)
        results = [subprocess.TimeoutExpired(command, 10) if timeout else result]
        options = {
            "capture_output": True,
            "text": True,
            "check": False,
            "stdin": subprocess.DEVNULL,
            "timeout": 10,
        }
        calls = [call(command, **options)]
        if not timeout and code == 0:
            if not isinstance(diagnostics, Diagnostics):
                diagnostics = Diagnostics(stdout=diagnostics or "")
            details = subprocess.CompletedProcess(
                dumpsys, diagnostics.code, stdout=diagnostics.stdout
            )
            results.append(
                subprocess.TimeoutExpired(dumpsys, 10) if diagnostics.timed_out else details
            )
            calls.append(call(dumpsys, **options))
            if diagnostics.accepted is not None:
                getprop = [*dumpsys[:4], "getprop", "debug.baukit.qa.accepted_anr"]
                results.append(subprocess.CompletedProcess(getprop, 0, stdout=diagnostics.accepted))
                calls.append(call(getprop, **options))
        with (
            patch.object(android_adb.subprocess, "run", side_effect=results) as run,
            contextlib.redirect_stderr(stderr),
        ):
            if report is None:
                status = android_adb.check_health("adb", "emulator-5556", 10)
            else:
                status = android_adb.check_health("adb", "emulator-5556", 10, report)
        self.assertEqual(run.call_args_list, calls)
        return status, stderr.getvalue()

    def test_anrs_and_crashes_in_system_ui_and_keyboards_fail(self):
        for event in ("am_anr", "am_crash"):
            for package in (
                "com.android.systemui",
                "com.google.android.inputmethod.latin",
                "com.android.inputmethod.latin",
            ):
                with self.subTest(event=event, package=package):
                    status, message = self.probe(
                        f"10-06 12:00:00 {event}: [0,123,{package},1,reason]\n"
                    )
                    self.assertEqual(status, 1)
                    self.assertIn(f"Android system process is unhealthy: {package}", message)
                    self.assertIn(f"10-06 12:00:00 {event}: [0,123,{package},1,reason]\n", message)

    def test_all_triggering_events_and_anr_summary_are_retained(self):
        events = (
            "10-06 12:00:00 am_anr: [0,123,com.android.systemui,1,first reason]",
            "10-06 12:00:01 am_crash: [0,124,com.android.inputmethod.latin,1,second reason]",
            "10-06 12:00:02 am_anr: [0,123,com.android.systemui,1,third reason]",
        )
        summary = "ANR in com.android.systemui\nPID: 123\nReason: Input dispatching timed out\n"
        diagnostics = summary + "CPU usage: unrelated details\nprivate stack frame\n"
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / "state/android-health.log"
            report.parent.mkdir()
            report.write_text("previous probe\n")
            status, stderr = self.probe("\n".join(events), diagnostics=diagnostics, report=report)
            self.assertEqual(status, 1)
            evidence = report.read_text()
        self.assertTrue(evidence.startswith("previous probe\n"))
        self.assertRegex(evidence, r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z emulator-5556 status=1\n")
        for event in events:
            self.assertIn(event, stderr)
            self.assertIn(event, evidence)
        self.assertIn(summary, stderr)
        self.assertTrue(evidence.endswith(stderr))
        self.assertNotIn("private stack frame", stderr)
        self.assertNotIn("CPU usage", evidence)

    def test_service_anr_summary_matches_the_reason_package(self):
        summary = (
            "ANR time: 2026-10-06 12:00:00\n"
            "PID: 123\nReason: executing service com.android.systemui/.SystemUIService\n"
            "ErrorId: 1234\nFrozen: false\n"
        )
        status, stderr = self.probe(
            "am_anr: [0,123,com.android.systemui,1,reason]",
            diagnostics=Diagnostics(stdout=summary, accepted="\n"),
        )
        self.assertEqual(status, 1)
        self.assertIn(summary, stderr)

    def test_unrelated_anr_summary_is_not_retained(self):
        for package in ("dev.baukit.example", "com.android.systemui.extra"):
            with self.subTest(package=package):
                diagnostics = (
                    f"ANR in {package}\nPID: 456\n"
                    "Reason: unrelated reason\nstack: com.android.systemui\n"
                )
                with tempfile.TemporaryDirectory() as directory:
                    report = Path(directory) / "state/android-health.log"
                    status, stderr = self.probe(
                        "am_anr: [0,123,com.android.systemui,1,reason]",
                        diagnostics=diagnostics,
                        report=report,
                    )
                    self.assertEqual(status, 1)
                    self.assertIn("dumpsys lastanr has no record of it", stderr)
                    self.assertNotIn("PID: 456", stderr)
                    self.assertNotIn(package, report.read_text())

    def test_dumpsys_anr_in_another_critical_package_is_reported(self):
        diagnostics = "ANR in com.android.inputmethod.latin\nPID: 456\nReason: keyboard\n"
        status, stderr = self.probe(
            "am_anr: [0,123,com.android.systemui,1,reason]", diagnostics=diagnostics
        )
        self.assertEqual(status, 1)
        self.assertIn("dumpsys lastanr reports an ANR in com.android.inputmethod.latin", stderr)
        self.assertIn("PID: 456", stderr)

    def test_diagnostics_failure_and_timeout_keep_the_unhealthy_status(self):
        event = "am_anr: [0,123,com.android.systemui,1,reason]"
        for settings, message in (
            ({"diagnostics": Diagnostics(code=7)}, "qa: Android ANR diagnostics failed: exit 7"),
            ({"diagnostics": Diagnostics(timed_out=True)}, "qa: Android ANR diagnostics timed out"),
        ):
            with self.subTest(settings=settings), tempfile.TemporaryDirectory() as directory:
                report = Path(directory) / "android-health.log"
                status, stderr = self.probe(event, report=report, **settings)
                self.assertEqual(status, 1)
                self.assertIn(event, stderr)
                self.assertIn(message, stderr)
                self.assertIn(message, report.read_text())

    def test_crash_with_quiet_dumpsys_reports_only_the_crash(self):
        event = "am_crash: [0,123,com.android.systemui,1,reason]"
        status, stderr = self.probe(event, diagnostics="")
        self.assertEqual(status, 1)
        self.assertIn(event, stderr)
        self.assertNotIn("dumpsys", stderr)

    def test_dumpsys_anr_fails_when_logcat_rotated(self):
        summary = "ANR in com.android.systemui\nPID: 123\nReason: Input dispatching timed out\n"
        status, stderr = self.probe("--------- beginning of events\n", diagnostics=summary)
        self.assertEqual(status, 1)
        self.assertIn("dumpsys lastanr reports an ANR in com.android.systemui", stderr)
        self.assertIn(summary, stderr)

    def test_logcat_anr_without_dumpsys_record_still_fails(self):
        event = (
            "11-02 10:18:44.491 698 2117 I am_anr  : [0,984,com.android.systemui,550026765,"
            "executing service com.android.systemui/.SystemUIService, waited 20092ms]"
        )
        status, stderr = self.probe(event, diagnostics="")
        self.assertEqual(status, 1)
        self.assertIn(
            "logcat am_anr shows the ANR above; dumpsys lastanr has no record of it", stderr
        )

    def test_manual_health_invocation_without_report_keeps_evidence(self):
        event = "am_crash: [0,123,com.android.systemui,1,reason]"
        with (
            patch.object(
                android_adb.sys, "argv", [str(SOURCE), "--check-health", "adb", "emulator-5556"]
            ),
            patch.object(
                android_adb.subprocess,
                "run",
                side_effect=[
                    subprocess.CompletedProcess([], 0, stdout=event),
                    subprocess.CompletedProcess([], 0, stdout=""),
                ],
            ),
            contextlib.redirect_stderr(io.StringIO()) as stderr,
        ):
            self.assertEqual(android_adb.main(), 1)
        self.assertIn(event, stderr.getvalue())

    def test_reports_record_probe_failure_timeout_and_healthy_status(self):
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / "state/android-health.log"
            self.assertEqual(self.probe(code=7, report=report)[0], 7)
            self.assertEqual(self.probe(timeout=True, report=report)[0], 124)
            self.assertEqual(self.probe(report=report), (0, ""))
            evidence = report.read_text()
        self.assertIn(
            "emulator-5556 status=7\nqa: Android system health probe failed: exit 7\n", evidence
        )
        self.assertIn(
            "emulator-5556 status=124\nqa: Android system health probe timed out\n", evidence
        )
        self.assertTrue(evidence.endswith("emulator-5556 status=0\n\n"))

    def test_healthy_system_and_unrelated_events_pass(self):
        for output in (
            "",
            "--------- beginning of events\n",
            "am_anr: [0,123,dev.baukit.example,1,reason]\n",
        ):
            with self.subTest(output=output):
                self.assertEqual(self.probe(output), (0, ""))

    def test_probe_failure_and_timeout_fail_closed(self):
        self.assertEqual(
            self.probe(code=7), (7, "qa: Android system health probe failed: exit 7\n")
        )
        self.assertEqual(
            self.probe(timeout=True), (124, "qa: Android system health probe timed out\n")
        )

    serial = "emulator-5556"

    def stop(self, listings, console, stop_timeout=120, probe_timeout=10, running=None):
        clock = FakeClock()
        listings = list(listings)
        console = list(console)
        running = list(running or [False])

        def run(command, **options):
            outcome = listings.pop(0) if len(listings) > 1 else listings[0]
            if outcome == "timeout":
                clock.now += options["timeout"]
                raise subprocess.TimeoutExpired(command, options["timeout"])
            return subprocess.CompletedProcess(command, 0, stdout=outcome)

        stderr = io.StringIO()

        def console_open(_serial):
            return console.pop(0) if len(console) > 1 else console[0]

        def process_running(_pid):
            return running.pop(0) if len(running) > 1 else running[0]

        with (
            patch.object(android_adb, "run_command", side_effect=run),
            patch.object(android_adb, "console_port_open", side_effect=console_open),
            patch.object(android_adb, "process_running", side_effect=process_running),
            contextlib.redirect_stderr(stderr),
        ):
            status = android_adb.wait_for_stop(
                "adb",
                android_adb.Emulator(self.serial, 4242),
                probe_timeout,
                stop_timeout,
                timing=android_adb.Timing(clock=clock, sleep=clock.sleep),
            )
        return status, stderr.getvalue(), clock.now

    def test_stop_waits_past_the_probe_timeout_for_adb_to_forget_the_serial(self):
        attached = "List of devices attached\nemulator-5556\toffline\n"
        gone = "List of devices attached\n"
        status, stderr, elapsed = self.stop([attached] * 8 + [gone], [False])
        self.assertEqual(status, 0)
        self.assertGreater(elapsed, 10)
        self.assertIn("emulator-5556 stopped after", stderr)

    def test_stop_waits_for_the_qemu_console_port_after_adb_forgot_the_serial(self):
        status, _, elapsed = self.stop(["List of devices attached\n"], [True, True, True, False])
        self.assertEqual(status, 0)
        self.assertGreaterEqual(elapsed, 4)

    def test_stop_waits_for_the_qemu_process_after_its_console_port_closed(self):
        gone = "List of devices attached\n"
        status, _, elapsed = self.stop([gone], [False], running=[True, True, False])
        self.assertEqual(status, 0)
        self.assertGreaterEqual(elapsed, 4)
        status, stderr, _ = self.stop([gone], [False], stop_timeout=30, running=[True])
        self.assertEqual(status, 124)
        self.assertIn("qemu process 4242 still running", stderr)

    def test_stop_waits_for_a_relay_that_outlives_its_emulator(self):
        gone = "List of devices attached\n"
        console_port = free_relay_console_port()
        self.serial = f"emulator-{console_port}"
        for port in (console_port + 1, console_port + 10001):
            with self.subTest(port=port), socket.create_server(("127.0.0.1", port)):
                status, stderr, _ = self.stop([gone], [False], stop_timeout=30)
                self.assertEqual(status, 124)
                self.assertIn(f"its adb relay still holds {port}", stderr)
        status, _, _ = self.stop([gone], [False], stop_timeout=30)
        self.assertEqual(status, 0)

    def test_stop_retries_a_probe_that_timed_out_under_load(self):
        status, _, _ = self.stop(["timeout", "timeout", "List of devices attached\n"], [False])
        self.assertEqual(status, 0)

    def test_stop_deadline_reports_what_still_holds_the_emulator(self):
        attached = "emulator-5556\tdevice\n"
        status, stderr, elapsed = self.stop([attached], [True], stop_timeout=30)
        self.assertEqual(status, 124)
        self.assertIn("did not stop within 30 s (still listed by adb)", stderr)
        self.assertLessEqual(elapsed, 30)
        status, stderr, _ = self.stop(["List of devices attached\n"], [True], stop_timeout=30)
        self.assertEqual(status, 124)
        self.assertIn("still holding its console port", stderr)

    def test_stop_probe_failure_is_returned(self):
        failed = subprocess.CompletedProcess(["adb", "devices"], 7, stdout="")
        stderr = io.StringIO()
        with (
            patch.object(android_adb, "run_command", return_value=failed),
            contextlib.redirect_stderr(stderr),
        ):
            emulator = android_adb.Emulator("emulator-5556")
            status = android_adb.wait_for_stop("adb", emulator, 10, 120)
        self.assertEqual(status, 7)
        self.assertIn("shutdown probe failed", stderr.getvalue())

    def test_console_port_is_closed_for_a_non_emulator_serial(self):
        self.assertFalse(android_adb.console_port_open("R5CT1234"))


OWN_READY = "List of devices attached\nemulator-5662\tdevice\nemulator-5664\tdevice\n"
FOREIGN_OFFLINE = OWN_READY + "emulator-5700\toffline\n"
OWN_OFFLINE = OWN_READY.replace("emulator-5662\tdevice", "emulator-5662\toffline")


class AndroidMaestroDeviceTests(unittest.TestCase):
    def await_devices(self, listings, grace=30, foreign_limit=360):
        clock = FakeClock()
        listings = list(listings)

        def run(command, **options):
            outcome = listings.pop(0) if len(listings) > 1 else listings[0]
            if outcome == "timeout":
                clock.now += options["timeout"]
                raise subprocess.TimeoutExpired(command, options["timeout"])
            return subprocess.CompletedProcess(command, 0, stdout=outcome)

        stderr = io.StringIO()
        serials = ("emulator-5662", "emulator-5664")
        targets = android_adb.MaestroTargets(serials, grace, foreign_limit, own_only=False)
        with (
            patch.object(android_adb, "run_command", side_effect=run),
            patch.dict(os.environ, {"BAUKIT_QA_POLL_SECONDS": "2"}),
            contextlib.redirect_stderr(stderr),
        ):
            status = android_adb.await_maestro_devices(
                "adb", targets, 10, timing=android_adb.Timing(clock=clock, sleep=clock.sleep)
            )
        return status, stderr.getvalue(), clock.now

    def test_ready_devices_pass_without_waiting(self):
        status, stderr, elapsed = self.await_devices(["* daemon started\n" + OWN_READY])
        self.assertEqual((status, stderr, elapsed), (0, "", 0))

    def test_a_foreign_transport_that_is_not_ready_delays_maestro_until_it_is(self):
        status, stderr, elapsed = self.await_devices([FOREIGN_OFFLINE] * 3 + [OWN_READY])
        self.assertEqual((status, elapsed), (0, 6))
        self.assertEqual(
            stderr,
            "qa: waiting for emulator-5700 (offline, not this run's) on adb;"
            f" {android_adb.MAESTRO_LISTING}\n",
        )

    def test_a_foreign_transport_that_never_gets_ready_fails_after_the_boot_timeout(self):
        status, stderr, elapsed = self.await_devices([FOREIGN_OFFLINE], foreign_limit=60)
        self.assertEqual((status, elapsed), (3, 60))
        self.assertIn(
            "qa: adb still lists emulator-5700 (offline, not this run's) after 60 s;", stderr
        )

    def test_an_own_device_that_returns_within_the_grace_passes(self):
        status, _, elapsed = self.await_devices([OWN_OFFLINE, "timeout", OWN_READY])
        self.assertEqual((status, elapsed), (0, 14))

    def test_an_own_device_off_adb_past_the_grace_names_its_serial_and_state(self):
        status, stderr, elapsed = self.await_devices([OWN_OFFLINE], grace=30)
        self.assertEqual((status, elapsed), (1, 30))
        self.assertEqual(
            stderr, "qa: emulator-5662 is offline on adb after 30 s; Maestro needs state device\n"
        )
        missing = "List of devices attached\nemulator-5664\tdevice\n"
        status, stderr, _ = self.await_devices([missing], grace=0)
        self.assertEqual(status, 1)
        self.assertIn("qa: emulator-5662 is not listed on adb after 0 s", stderr)

    def test_an_adb_server_that_does_not_answer_counts_against_the_grace(self):
        status, stderr, _ = self.await_devices(["timeout"], grace=30)
        self.assertEqual(status, 1)
        self.assertIn("qa: adb devices did not answer after 30 s", stderr)

    def test_own_only_ignores_foreign_offline_transports_but_still_checks_own_serials(self):
        clock = FakeClock()
        stderr = io.StringIO()
        targets = android_adb.MaestroTargets(
            ("emulator-5662", "emulator-5664"), grace=10, foreign_limit=60, own_only=True
        )
        listing = subprocess.CompletedProcess(["adb", "devices"], 0, stdout=FOREIGN_OFFLINE)
        with (
            patch.object(android_adb, "run_command", return_value=listing),
            patch.dict(os.environ, {"BAUKIT_QA_POLL_SECONDS": "2"}),
            contextlib.redirect_stderr(stderr),
        ):
            status = android_adb.await_maestro_devices(
                "adb", targets, 10, timing=android_adb.Timing(clock=clock, sleep=clock.sleep)
            )
        self.assertEqual((status, stderr.getvalue(), clock.now), (0, "", 0))

    def test_report_names_every_transport_that_is_not_ready(self):
        stderr = io.StringIO()
        listing = subprocess.CompletedProcess(["adb", "devices"], 0, stdout=FOREIGN_OFFLINE)
        with (
            patch.object(android_adb, "run_command", return_value=listing),
            contextlib.redirect_stderr(stderr),
        ):
            status = android_adb.report_unready_transports("adb", ("emulator-5662",), 10)
        self.assertEqual(status, 0)
        self.assertIn(
            "qa: adb now reports emulator-5700 (offline, not this run's);", stderr.getvalue()
        )


def stat(busy: int, idle: int, cores: int = 4) -> str:
    lines = [f"cpu  {busy} 0 0 {idle} 0 0 0 0 0 0"]
    lines += [f"cpu{index} 0 0 0 0 0 0 0 0 0 0" for index in range(cores)]
    return "\n".join(lines) + "\n"


class FakeClock:
    def __init__(self):
        self.now = 0.0

    def __call__(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds


ANR_FOCUS = "  mCurrentFocus=Window{8dbc30a u0 Application Not Responding: com.android.systemui}"
SYSTEMUI_TIMEOUT = (
    "SERVICE com.android.systemui/.keyguard.KeyguardService 1 pid=964\n"
    "    Failure while dumping the service: java.io.IOException: Timeout\n"
)
SYSTEMUI_ANSWER = "SERVICE com.android.systemui/.keyguard.KeyguardService 1 pid=964\n"
LAUNCHER_FOCUS = "  mCurrentFocus=Window{1 u0 com.android.launcher3/.Launcher}"


class BootingDevice:
    """A device whose system UI answers after some probes, with its event log and ANR record."""

    def __init__(self, *events, last_anr="", answers_after=0):
        self.events = [
            f"am_{event}: [0,123,com.android.systemui,1,executing service]" for event in events
        ]
        self.last_anr = last_anr
        self.unanswered = answers_after
        self.properties = {}

    def run(self, command, **_options):
        return subprocess.CompletedProcess(command, 0, stdout=self.reply(*command[3:]) or "")

    def reply(self, *command):
        match command:
            case ("shell", "dumpsys", "activity", "service", _):
                self.unanswered -= 1
                return SYSTEMUI_ANSWER if self.unanswered < 0 else SYSTEMUI_TIMEOUT
            case ("shell", "setprop", name, value):
                self.properties[name] = value
            case ("shell", "getprop", name):
                return self.properties.get(name, "")
            case ("shell", "logcat", "-b", "events", "-c"):
                self.events = []
            case ("logcat", *_):
                return "\n".join(self.events)
        return {
            ("shell", "pidof", "com.android.systemui"): "964\n",
            ("shell", "dumpsys", "window", "displays"): LAUNCHER_FOCUS,
            ("shell", "dumpsys", "activity", "lastanr"): self.last_anr,
        }.get(command, "")


def system_ui_anr(time):
    return (
        f"ANR time: {time}\nPID: 123\n"
        "Reason: executing service com.android.systemui/.keyguard.KeyguardService\n"
    )


class AndroidReadyTests(unittest.TestCase):
    def on(self, device, action):
        error = io.StringIO()
        with (
            patch.object(android_adb.subprocess, "run", side_effect=device.run),
            patch.dict(android_adb.os.environ, {"BAUKIT_QA_POLL_SECONDS": "0"}),
            contextlib.redirect_stderr(error),
        ):
            status = action()
        return status, error.getvalue()

    def wait(self, device, timeout=60):
        return self.on(
            device, lambda: android_adb.wait_until_ready("adb", "emulator-5556", 10, timeout)
        )

    def check(self, device):
        return self.on(device, lambda: android_adb.check_health("adb", "emulator-5556", 10))

    def test_ready_means_that_the_system_ui_answers(self):
        device = BootingDevice(answers_after=5)
        self.assertEqual(self.wait(device), (0, ""))
        self.assertEqual(device.unanswered, -3)

    def test_a_system_ui_that_never_answers_ends_with_the_reason_and_the_anr(self):
        device = BootingDevice("anr", answers_after=1_000_000)
        status, error = self.wait(device, timeout=0.05)
        self.assertEqual(status, 124)
        self.assertIn("last idle probe: systemui pid 964 does not answer", error)
        self.assertIn("the system UI of emulator-5556 was not ready after 0.05 s", error)
        self.assertIn(device.events[0], error)

    def test_a_device_that_is_gone_ends_the_wait_with_the_error_of_adb(self):
        error = "error: device 'emulator-5556' not found"

        class GoneDevice:
            def run(self, command, **_options):
                return subprocess.CompletedProcess(command, 1, stdout="", stderr=f"{error}\n")

        with patch.dict(android_adb.os.environ, {"BAUKIT_QA_DETACH_GRACE_SECONDS": "0"}):
            status, output = self.wait(GoneDevice(), timeout=5)
        self.assertEqual(status, 1)
        self.assertIn(f"emulator-5556 has been gone from adb for 0 s: {error}", output)
        self.assertIn(f"health probe failed: {error}", output)
        self.assertNotIn("was not ready after", output)

    def test_an_anr_of_the_boot_does_not_count_against_the_run(self):
        for last_anr in ("", system_ui_anr("2026-10-06 12:00:00")):
            with self.subTest(last_anr=last_anr):
                device = BootingDevice("anr", last_anr=last_anr, answers_after=2)
                status, error = self.wait(device)
                self.assertEqual(status, 0)
                self.assertIn("recovered from an ANR during its boot", error)
                self.assertEqual(self.check(device), (0, ""))

    def test_an_anr_after_the_boot_counts(self):
        device = BootingDevice("anr", last_anr=system_ui_anr("2026-10-06 12:00:00"))
        self.assertEqual(self.wait(device)[0], 0)
        device.last_anr = system_ui_anr("2026-10-06 12:05:00")
        self.assertEqual(self.check(device)[0], 1)
        device.last_anr = ""
        device.events = BootingDevice("anr").events
        self.assertEqual(self.check(device)[0], 1)

    def test_a_crash_during_the_boot_fails(self):
        for events in (("crash",), ("anr", "crash")):
            with self.subTest(events=events):
                self.assertEqual(self.wait(BootingDevice(*events))[0], 1)


class AndroidIdleTests(unittest.TestCase):
    def wait(self, windows, timeout=60, answers=()):
        answers = list(answers)
        clock = FakeClock()
        commands = []
        last = windows[-1]

        def shell(adb, serial, timeout, *command):
            commands.append(command)
            if command[0] == "pidof":
                return "964\n"
            if command[:3] == ("dumpsys", "activity", "service"):
                return answers.pop(0) if answers else SYSTEMUI_ANSWER
            if command[0] == "dumpsys":
                return windows.pop(0) if windows else last
            return ""

        error = io.StringIO()
        with (
            patch.object(android_adb, "shell", side_effect=shell),
            patch.dict(android_adb.os.environ, {"BAUKIT_QA_POLL_SECONDS": "2"}),
            contextlib.redirect_stderr(error),
        ):
            status = android_adb.wait_for_idle(
                "adb",
                "emulator-5556",
                10,
                timeout,
                timing=android_adb.Timing(clock=clock, sleep=clock.sleep),
            )
        return status, error.getvalue(), commands

    def lost(self, probes):
        clock = FakeClock()
        errors = iter(probes)
        error = io.StringIO()
        with (
            patch.object(android_adb, "shell", return_value=None),
            patch.object(android_adb, "transport_error", side_effect=lambda *_: next(errors)),
            patch.dict(android_adb.os.environ, {"BAUKIT_QA_POLL_SECONDS": "10"}),
            contextlib.redirect_stderr(error),
        ):
            status = android_adb.wait_for_idle(
                "adb",
                "emulator-5556",
                10,
                60,
                timing=android_adb.Timing(clock=clock, sleep=clock.sleep),
            )
        return status, clock.now

    def test_only_a_device_that_stays_gone_ends_the_wait_early(self):
        self.assertEqual(self.lost(["device offline"] * 6), (1, 30))
        self.assertEqual(self.lost(["device offline", "device offline", ""] * 2), (124, 60))

    def test_three_matching_probes_are_idle(self):
        status, error, commands = self.wait([LAUNCHER_FOCUS])
        self.assertEqual((status, error), (0, ""))
        self.assertNotIn("broadcast", [part for command in commands for part in command])

    def test_an_anr_dialog_is_closed_and_the_wait_restarts(self):
        status, error, commands = self.wait([ANR_FOCUS, LAUNCHER_FOCUS])
        self.assertEqual(status, 0)
        self.assertIn(
            ("am", "broadcast", "-a", "android.intent.action.CLOSE_SYSTEM_DIALOGS"), commands
        )
        self.assertIn(f"qa: closing an ANR dialog on emulator-5556: {ANR_FOCUS.strip()}", error)
        self.assertEqual(sum(command[0] == "pidof" for command in commands), 4)

    def test_deadline_reports_the_last_probe(self):
        for windows, focus in (
            ("  mCurrentFocus=null", "mCurrentFocus=null"),
            ("", "no mCurrentFocus line"),
        ):
            with self.subTest(focus=focus):
                status, error, _ = self.wait([windows], timeout=10)
                self.assertEqual(status, 124)
                self.assertTrue(
                    error.endswith(
                        "qa: systemui did not settle before the idle deadline\n"
                        f"qa: last idle probe: systemui pid 964 answers, {focus}\n"
                    ),
                    error,
                )


class AndroidKeyboardTests(unittest.TestCase):
    def warm(self, dumps, *, start="Starting: Intent", code=0, timeout=10):
        clock = FakeClock()
        commands = []
        dumps = list(dumps)

        def run(command, **options):
            commands.append(" ".join(command[4:]))
            if "start" in command:
                if start == "timeout":
                    clock.now += options["timeout"]
                    raise subprocess.TimeoutExpired(command, options["timeout"])
                return subprocess.CompletedProcess(command, code, stdout=start, stderr="")
            if "dumpsys" not in command:
                return subprocess.CompletedProcess(command, 0, stdout="")
            dump = dumps.pop(0) if len(dumps) > 1 else dumps[0]
            return subprocess.CompletedProcess(command, int(dump is None), stdout=dump or "")

        error = io.StringIO()
        with (
            patch.object(android_adb, "run_command", side_effect=run),
            patch.dict(os.environ, {"BAUKIT_QA_POLL_SECONDS": "2"}),
            contextlib.redirect_stderr(error),
        ):
            status = android_adb.warm_keyboard(
                "adb",
                "emulator-5556",
                3,
                timeout,
                timing=android_adb.Timing(clock=clock, sleep=clock.sleep),
            )
        return status, error.getvalue(), commands

    def test_it_waits_until_the_keyboard_itself_is_shown_and_goes_home(self):
        requested = "  mInputShown=true\n  mIsInputViewShown=false mStatusIcon=0"
        shown = "  mInputShown=true\n  mIsInputViewShown=true mStatusIcon=0"
        status, error, commands = self.warm([None, requested, shown])
        self.assertEqual((status, error), (0, "qa: keyboard on emulator-5556 opened after 4 s\n"))
        self.assertEqual(
            commands,
            [
                "am start -a android.settings.APP_SEARCH_SETTINGS",
                *["dumpsys input_method"] * 3,
                "input keyevent KEYCODE_HOME",
            ],
        )

    def test_a_keyboard_without_its_own_state_counts_by_the_system_server(self):
        self.assertEqual(self.warm(["  mInputShown=false", "  mInputShown=true"])[0], 0)

    def test_a_keyboard_that_stays_closed_fails_after_the_timeout(self):
        for dump, state in (
            ("  mInputShown=false", "mInputShown=false"),
            ("", "dumpsys input_method names no keyboard state"),
            (None, "dumpsys input_method failed"),
        ):
            with self.subTest(state=state):
                status, error, commands = self.warm([dump])
                self.assertEqual(status, 124)
                self.assertIn(
                    f"the keyboard did not open on emulator-5556 within 10 s ({state})", error
                )
                self.assertEqual(commands[-1], "input keyevent KEYCODE_HOME")

    def test_a_search_that_android_does_not_know_fails_at_once(self):
        unknown = "Starting: Intent\nError: Activity not started, unable to resolve Intent"
        status, error, commands = self.warm(["  mInputShown=true"], start=unknown)
        self.assertEqual(status, 1)
        self.assertIn("emulator-5556: Error: Activity not started", error)
        self.assertEqual(len(commands), 1)
        status, error, _ = self.warm([""], start="", code=7)
        self.assertEqual(status, 1)
        self.assertIn("am start ended with 7", error)

    def test_a_slow_start_of_the_search_still_waits_for_the_keyboard(self):
        self.assertEqual(self.warm(["  mInputShown=true"], start="timeout")[0], 0)


class AndroidSettleTests(unittest.TestCase):
    def settle(self, samples, attached=0, timeout=60):
        clock = FakeClock()
        commands = []
        last = samples[-1]

        def shell(adb, serial, timeout, *command):
            commands.append(command)
            if command[0] == "cmd":
                clock.now += 5
                return ""
            return samples.pop(0) if samples else last

        output = io.StringIO()
        error = io.StringIO()
        with (
            patch.object(android_adb, "shell", side_effect=shell),
            patch.object(android_adb, "attached", return_value=attached),
            patch.dict(android_adb.os.environ, {"BAUKIT_QA_POLL_SECONDS": "2"}),
            contextlib.redirect_stdout(output),
            contextlib.redirect_stderr(error),
        ):
            status = android_adb.settle(
                "adb",
                "emulator-5556",
                10,
                timeout,
                timing=android_adb.Timing(clock=clock, sleep=clock.sleep),
            )
        return status, output.getvalue(), error.getvalue(), commands, clock.now

    def test_quiet_device_settles_after_dexopt(self):
        status, output, _, commands, _ = self.settle([stat(0, 0), stat(200, 1000)])
        self.assertEqual(status, 0)
        self.assertEqual(commands[0], ("cmd", "package", "bg-dexopt-job"))
        self.assertEqual(output, "qa: emulator-5556 settled in 15 s\n")

    def test_busy_window_is_not_quiet(self):
        status, output, _, _, _ = self.settle([stat(0, 0), stat(3000, 1000), stat(3100, 2000)])
        self.assertEqual(status, 0)
        self.assertEqual(output, "qa: emulator-5556 settled in 25 s\n")

    def test_busy_device_saves_anyway_after_the_deadline(self):
        samples = [stat(busy * 1000, busy * 100) for busy in range(1, 50)]
        status, output, _, _, now = self.settle(samples, timeout=60)
        self.assertEqual(status, 0)
        self.assertEqual(
            output, "qa: emulator-5556 did not settle within 60 s; saving the snapshot anyway\n"
        )
        self.assertEqual(now, 60)

    def test_lost_device_fails(self):
        status, output, error, _, _ = self.settle([None], attached=1)
        self.assertEqual(status, 1)
        self.assertEqual(output, "")
        self.assertEqual(error, "qa: lost emulator-5556 while it settled\n")

    def test_failed_probe_on_an_attached_device_keeps_waiting(self):
        status, output, _, _, _ = self.settle([stat(0, 0), None, stat(10, 990), stat(20, 1980)])
        self.assertEqual(status, 0)
        self.assertEqual(output, "qa: emulator-5556 settled in 35 s\n")

    def test_busy_cores_scale_with_the_guest_core_count(self):
        before = android_adb.cpu_counters(stat(0, 0, cores=4))
        after = android_adb.cpu_counters(stat(50, 50, cores=4))
        self.assertEqual(android_adb.busy_cores(before, after), 2.0)
        self.assertEqual(android_adb.busy_cores(after, after), 0.0)
        self.assertIsNone(android_adb.cpu_counters("garbage"))

    def test_settle_deadline_rejects_nonpositive_values(self):
        with (
            patch.dict(android_adb.os.environ, {"BAUKIT_QA_SETTLE_TIMEOUT_SECONDS": "0"}),
            patch.object(
                android_adb.sys, "argv", ["android-adb.py", "--settle", "adb", "emulator-5556"]
            ),
            self.assertRaisesRegex(
                ValueError, "BAUKIT_QA_SETTLE_TIMEOUT_SECONDS must be a positive finite number"
            ),
        ):
            android_adb.main()


class AndroidSnapshotTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.sdk = self.root / "sdk"
        self.image = self.sdk / "system-images/android-36/google_apis/x86_64"
        self.image.mkdir(parents=True)
        (self.image / "source.properties").write_text("Pkg.Revision=7\n")
        self.config = self.root / "config.ini"
        self.config.write_text(
            "image.sysdir.1=system-images/android-36/google_apis/x86_64/\n"
            "hw.ramSize=2048\nhw.cpu.ncore=4\ndisk.dataPartition.size=6G\nvm.heapSize=256\navd.ini.displayname=test\n"
        )

    def name(self, *emulator_args, schema="1"):
        arguments = emulator_args or ("-memory", "2048")
        return android_adb.snapshot_name(self.config, self.sdk, schema, *arguments)

    def test_same_inputs_give_the_same_name(self):
        self.assertEqual(self.name(), self.name())
        self.assertRegex(self.name(), r"^baukit-clean-[0-9a-f]{12}$")

    def test_each_input_changes_the_name(self):
        original = self.name()
        self.assertNotEqual(self.name("-memory", "3072"), original)
        self.assertNotEqual(self.name("-memory", "2048", "-cores", "2"), original)
        self.assertNotEqual(self.name("-memory", "2048", "-camera-back", "none"), original)
        self.assertNotEqual(self.name(schema="2"), original)
        (self.image / "source.properties").write_text("Pkg.Revision=8\n")
        self.assertNotEqual(self.name(), original)
        (self.image / "source.properties").write_text("Pkg.Revision=7\n")
        self.assertEqual(self.name(), original)
        text = self.config.read_text()
        for old, new in (
            ("hw.ramSize=2048", "hw.ramSize=4096"),
            ("dataPartition.size=6G", "dataPartition.size=8G"),
            ("vm.heapSize=256", "vm.heapSize=512"),
        ):
            self.config.write_text(text.replace(old, new))
            self.assertNotEqual(self.name(), original, new)
        self.config.write_text(text.replace("android-36", "android-35"))
        self.assertNotEqual(self.name(), original)
        self.config.write_text(text)
        self.assertEqual(self.name(), original)
        (self.sdk / "emulator").mkdir()
        (self.sdk / "emulator/source.properties").write_text("Pkg.Revision=37.3.10\n")
        self.assertNotEqual(self.name(), original)

    def test_non_hardware_settings_and_order_keep_the_name(self):
        original = self.name()
        lines = self.config.read_text().splitlines()
        self.config.write_text(
            "\n".join(reversed(lines)).replace("displayname=test", "displayname=other") + "\n"
        )
        self.assertEqual(self.name(), original)

    def snapshot(self, avd, name, ready=True, age=0):
        directory = avd / "snapshots" / name
        directory.mkdir(parents=True)
        os.utime(directory, (1_000_000 - age, 1_000_000 - age))
        if ready:
            (avd / f"{name}.ready").touch()

    def prune(self, avd, keep, loaded=frozenset()):
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(android_adb.prune_snapshots(avd, keep, set(loaded)), 0)
        return (
            sorted(path.name for path in (avd / "snapshots").iterdir()),
            sorted(path.name for path in avd.glob("*.ready")),
        )

    def test_prune_removes_every_other_baukit_snapshot(self):
        avd = self.root / "test-qa.avd"
        self.snapshot(avd, "baukit-clean", ready=False)
        self.snapshot(avd, "baukit-clean-aaaaaaaaaaaa", age=20)
        self.snapshot(avd, "baukit-clean-bbbbbbbbbbbb", age=10)
        self.snapshot(avd, "baukit-clean-cccccccccccc", ready=False, age=1)
        self.snapshot(avd, "baukit-clean-dddddddddddd")
        (avd / "snapshots/default_boot").mkdir()
        (avd / "baukit-clean-eeeeeeeeeeee.ready").touch()
        self.assertEqual(
            self.prune(avd, "baukit-clean-dddddddddddd"),
            (
                ["baukit-clean-dddddddddddd", "default_boot"],
                ["baukit-clean-dddddddddddd.ready"],
            ),
        )
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(
                android_adb.prune_snapshots(self.root / "missing", "baukit-clean-x", set()), 0
            )

    def test_prune_keeps_snapshots_that_running_emulators_loaded(self):
        avd = self.root / "test-qa.avd"
        self.snapshot(avd, "baukit-clean-aaaaaaaaaaaa", age=20)
        self.snapshot(avd, "baukit-clean-bbbbbbbbbbbb", age=10)
        self.snapshot(avd, "baukit-clean-dddddddddddd")
        self.assertEqual(
            self.prune(avd, "baukit-clean-dddddddddddd", {"baukit-clean-aaaaaaaaaaaa"})[0],
            ["baukit-clean-aaaaaaaaaaaa", "baukit-clean-dddddddddddd"],
        )

    def test_stale_tags_are_baukit_tags_without_a_snapshot_directory(self):
        avd = self.root / "test-qa.avd"
        self.snapshot(avd, "baukit-clean-bbbbbbbbbbbb")
        self.snapshot(avd, "baukit-clean-dddddddddddd")
        listing = (
            "List of snapshots present on all disks:\n"
            "ID        TAG                 VM SIZE                DATE       VM CLOCK\n"
            "--        baukit-clean-aaaaaaaaaaaa    68M 2026-11-03 11:08:12   00:03:09.504\n"
            "--        baukit-clean-bbbbbbbbbbbb    68M 2026-11-04 13:54:29   00:01:15.416\n"
            "--        baukit-clean-cccccccccccc    68M 2026-11-05 00:59:34   00:00:59.652\n"
            "--        baukit-clean-dddddddddddd    68M 2026-11-06 08:54:34   00:01:17.943\n"
            "--        baukit-clean-eeeeeeeeeeee    68M 2026-11-07 02:54:01   00:00:47.639\n"
            "--        default_boot    68M 2026-11-07 23:13:25   00:00:42.868\n"
            "OK\n"
        )
        self.assertEqual(
            android_adb.stale_snapshot_tags(
                listing, avd, "baukit-clean-eeeeeeeeeeee", {"baukit-clean-cccccccccccc"}
            ),
            ["baukit-clean-aaaaaaaaaaaa"],
        )

    def test_loaded_snapshots_reads_emulator_command_lines_for_the_avd(self):
        proc = self.root / "proc"
        for pid, args in (
            (
                "10",
                [
                    "emulator",
                    "-avd",
                    "test-qa",
                    "-port",
                    "5790",
                    "-snapshot",
                    "baukit-clean-aaaaaaaaaaaa",
                ],
            ),
            ("11", ["qemu", "-avd", "other-qa", "-snapshot", "baukit-clean-bbbbbbbbbbbb"]),
            ("12", ["emulator", "-avd", "test-qa", "-no-snapshot-load"]),
            ("self", ["python3"]),
        ):
            (proc / pid).mkdir(parents=True)
            (proc / pid / "cmdline").write_bytes("\0".join(args).encode() + b"\0")
        self.assertEqual(
            android_adb.loaded_snapshots("test-qa", proc), {"baukit-clean-aaaaaaaaaaaa"}
        )
