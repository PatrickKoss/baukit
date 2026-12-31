import json
import os
import random
import re
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from process_runner import run_process, start_process

TEMPLATES = Path(__file__).resolve().parents[1] / "templates/mobile/mobile"
HANG_WATCHDOG_SECONDS = 120
FIRST_TEST_CONSOLE_PORT = 5600
LAST_EMULATOR_CONSOLE_PORT = 5682
PORTS_PER_EMULATOR = 2
FIRST_RELAY_TEST_CONSOLE_PORT = 10000
RELAY_PORT_OFFSETS = (0, 1, 10001, 20001)
LOCAL_PORT_RANGE = Path("/proc/sys/net/ipv4/ip_local_port_range")
CALLER_SETTING_PREFIXES = ("BAUKIT_", "CCACHE_", "EXPO_", "PRUEFSTAND_", "RCT_USE_", "pnpm_config_")
CALLER_SETTINGS = (
    "APP_VARIANT",
    "CARGO_TARGET_DIR",
    "JAVA_TOOL_OPTIONS",
    "MAESTRO_DIR",
    "USE_CCACHE",
)

REFUSED_SNAPSHOT = """
echo "WARNING      | Failed to load snapshot '$snapshot'"
echo "USER_INFO    | The emulator is starting from scratch. Reason: different AVD configuration"
"""
RUN_UNTIL_KILLED = """
while [[ "$1" != -port ]]; do shift; done
touch "$EVENTS.alive-$2"
while [[ -e "$EVENTS.alive-$2" ]] && kill -0 "$TEST_RUNNER_PID"; do sleep 0.05; done
"""
HANG = 'while kill -0 "$TEST_RUNNER_PID"; do sleep 0.05; done'


def port_in_use(port: int) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.2):
            return True
    except OSError:
        return False


def alive(pid: int) -> bool:
    return Path(f"/proc/{pid}").exists()


def listen_on(proc: Path, *ports: int) -> None:
    """Lists listeners on 127.0.0.1:`ports` in a fake /proc."""
    (proc / "net").mkdir()
    rows = "".join(f"   0: 0100007F:{port:04X} 00000000:0000 0A\n" for port in ports)
    (proc / "net/tcp").write_text(f"  sl  local_address rem_address   st\n{rows}")


def free_console_ports(count: int, start: int = FIRST_TEST_CONSOLE_PORT) -> int:
    """First even console port of `count` emulators whose ports no real emulator holds."""
    span = count * PORTS_PER_EMULATOR
    for first in range(start, LAST_EMULATOR_CONSOLE_PORT - span + 2, PORTS_PER_EMULATOR):
        if not any(port_in_use(port) for port in range(first, first + span)):
            return first
    raise AssertionError(f"no free block of {count} emulator console ports from {start}")


def port_can_be_bound(port: int) -> bool:
    try:
        socket.create_server(("127.0.0.1", port)).close()
    except OSError:
        return False
    return True


def free_relay_console_port() -> int:
    """Console port whose relay ports are free and below the range Linux gives to connections."""
    first_local_port = int(LOCAL_PORT_RANGE.read_text().split()[0])
    ports = range(FIRST_RELAY_TEST_CONSOLE_PORT, first_local_port - RELAY_PORT_OFFSETS[-1], 2)
    for console in random.SystemRandom().sample(ports, len(ports)):
        if all(port_can_be_bound(console + offset) for offset in RELAY_PORT_OFFSETS):
            return console
    raise AssertionError(f"no free relay ports for a console port in {ports}")


SEED_WAIT_FLOW = """appId: test
---
- launchApp
- extendedWaitUntil:
    visible:
      id: perf-(pass|fail)
    timeout: 600000  # seeds 100,000 rows
"""


def render(
    source: str,
    backend: bool,
    *,
    auth_enabled: bool = False,
    auth_oidc: bool = False,
) -> str:
    flags = {"backend": backend, "auth_oidc": auth_oidc, "auth_enabled": auth_enabled}
    condition = r"{% if context\.(\w+)(?: and context\.(\w+))? %}"
    pattern = condition + r"((?:(?!{% if).)*?){% endif (?:%}|-%}\s*)"
    while "{% if" in source:

        def choose(match):
            yes, _, no = match[3].partition("{% else %}")
            names = [name for name in match.group(1, 2) if name]
            return yes if all(flags[name] for name in names) else no

        source, count = re.subn(pattern, choose, source, flags=re.S)
        if not count:
            raise ValueError("unsupported template condition")
    for key, value in (
        ("app_name", "test"),
        ("app_crate", "test"),
        ("app_env", "TEST"),
        ("template_version", "test"),
        ("mobile_client_id", "test-mobile"),
        ("mobile_redirect_path", "oauth"),
        ("qa_ports.postgres", "15432"),
        ("qa_ports.redis", "16379"),
        ("qa_ports.api", "18080"),
        ("qa_ports.ops", "19090"),
        ("qa_ports.keycloak", "18081"),
    ):
        source = source.replace("{{ context." + key + " }}", value)
    return source


def process_running(pid):
    state = run_process(
        ["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True
    ).stdout.strip()
    return bool(state) and not state.startswith("Z")


def end_process(pid):
    os.kill(pid, signal.SIGKILL)
    deadline = time.monotonic() + HANG_WATCHDOG_SECONDS
    while process_running(pid):
        assert time.monotonic() < deadline, f"process {pid} does not end"
        time.sleep(0.01)


def until_the_runner_ends():
    """A program that sleeps while the process that starts it runs the tests."""
    return f"import os, time\nwhile os.getppid() == {os.getpid()}: time.sleep(0.1)"


def await_command_line(process):
    """Popen returns while the exec still runs, and until its end /proc shows no arguments."""
    command_line = Path(f"/proc/{process.pid}/cmdline")
    deadline = time.monotonic() + 10
    while not command_line.read_bytes() and time.monotonic() < deadline:
        time.sleep(0.001)
    return process


def start_sleeper(test, *arguments, **options):
    """A process that runs its own code by now: Python does not start in a deleted directory."""
    program = f"print('up', flush=True)\n{until_the_runner_ends()}"
    command = [sys.executable, "-c", program, *arguments]
    process = start_process(command, stdout=subprocess.PIPE, text=True, **options)
    test.addCleanup(process.wait)
    test.addCleanup(process.kill)
    with process.stdout as output:
        test.assertEqual(output.readline(), "up\n")
    return process


def fake_emulator(test, avd, port):
    """A process with the command line of an emulator, until the fake adb gets `emu kill`."""
    alive = Path(f"{test.events}.alive-{port}")
    alive.touch()
    loop = 'while [ -e "$0" ] && kill -0 "$TEST_RUNNER_PID"; do sleep 0.05; done'
    command = ["sh", "-c", loop, str(alive), "-avd", avd, "-port", str(port), "-x"]
    emulator = start_process(command, env=test.environment)
    test.addCleanup(emulator.wait)
    test.addCleanup(emulator.kill)
    return await_command_line(emulator)


class AndroidQaTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.mobile = self.root / "mobile"
        self.scripts = self.mobile / "scripts/qa"
        self.scripts.mkdir(parents=True)
        for name in (
            "android.sh",
            "android-engine-google.sh",
            "android-env.sh",
            "android-broker.sh",
            "services.sh",
            "android-adb.py",
            "android-host-lock.py",
            "android-session.py",
            "android-app-log.py",
            "default-build-variant.py",
            "ios-app-crashes.py",
            "maestro-left-out.py",
            "maestro-tags.py",
            "maestro-waits.py",
            "run-maestro.sh",
        ):
            (self.scripts / name).write_text(
                render((TEMPLATES / "scripts/qa" / name).read_text(), True)
            )
        (self.scripts / "android-emulator.sh").write_text('exec "$@"\n')
        self.state = self.mobile / ".qa"
        self.state.mkdir()
        self.sdk = self.root / "sdk"
        self.tools = self.root / "tools"
        self.tools.mkdir()
        self.events = self.root / "events"
        self.attached = self.root / "attached"
        self.environment = {
            **{
                name: value
                for name, value in os.environ.items()
                if not name.startswith(CALLER_SETTING_PREFIXES) and name not in CALLER_SETTINGS
            },
            "PATH": f"{self.tools}:{os.environ['PATH']}",
            "ANDROID_HOME": str(self.sdk),
            "ANDROID_SDK_ROOT": str(self.sdk),
            "ANDROID_AVD_HOME": str(self.root / "avd"),
            "EVENTS": str(self.events),
            "TEST_RUNNER_PID": str(os.getpid()),
            "ATTACHED": str(self.attached),
            "FOREIGN": str(self.root / "foreign"),
            "QA_STATE": str(self.state),
            "FAILURE": "",
            "BAUKIT_QA_DEVICE_OWNER_PID": str(os.getpid()),
            "BAUKIT_QA_ADB_TIMEOUT_SECONDS": "10",
            "BAUKIT_QA_STOP_TIMEOUT_SECONDS": "0.5",
            "BAUKIT_QA_SKIP_BUILD": "1",
            "BAUKIT_QA_ANDROID_WARM_POOL": "0",
            "XDG_CACHE_HOME": str(self.root / "xdg-cache"),
            "BAUKIT_QA_POLL_SECONDS": "0",
            "BAUKIT_QA_IOS_CRASH_REPORT_SECONDS": "0",
            "BAUKIT_QA_ANDROID_MAX_LOAD_PER_CORE": "1000",
            "BAUKIT_QA_PROC_ROOT": str(self.root / "proc"),
        }
        (self.root / "proc").mkdir()
        (self.root / "proc/loadavg").write_text("0.00 0.00 0.00 1/100 1\n")
        base_avd = self.root / "avd/test-qa.avd"
        base_avd.mkdir(parents=True)
        (base_avd / "config.ini").write_text("hw.device.name=pixel_6\nhw.ramSize=4096\n")
        (self.root / "avd/test-qa.ini").write_text(f"path={base_avd}\ntarget=android-36\n")
        self.executable(
            self.sdk / "platform-tools/adb",
            r"""
printf 'adb %s\n' "$*" >> "$EVENTS"
case "$*" in
  devices)
    [[ "$FAILURE" != devices ]] || exit 7
    if [[ -f "$ATTACHED" ]]; then
      { echo emulator-5556; cat "$QA_STATE/android-serial" 2>/dev/null || true; } |
        sort -u | grep -vxF "${GONE:-none}" | awk '{ print $1 "\tdevice" }'
    fi
    if [[ -f "$FOREIGN" ]]; then
      printf 'emulator-5700\toffline\n'
      left="$(cat "$FOREIGN")"
      if [[ "$left" == 1 ]]; then rm -f "$FOREIGN"
      elif [[ "$left" != forever ]]; then echo $((left - 1)) > "$FOREIGN"; fi
    fi ;;
  *'emu avd name')
    [[ "$FAILURE" != avd ]] || exit 8
    if [[ "$FAILURE" == foreign ]]; then echo other-product; else echo test-qa; fi ;;
  *'emu kill')
    [[ "$FAILURE" != kill ]] || exit 9
    rm -f "$EVENTS.alive-${2#emulator-}"
    if [[ "$FAILURE" != disconnect ]]; then rm -f "$ATTACHED"; fi ;;
  *'shell am start '*)
    [[ "$FAILURE" != launch ]] || { echo 'Error: Activity class does not exist.'; exit 17; }
    [[ "$FAILURE" != launch-soft ]] || echo 'Error: Activity class does not exist.' ;;
  *' install -r '*) [[ "$FAILURE" != install ]] ||
    { echo 'Failure [INSTALL_FAILED_OLDER_SDK]'; exit 18; } ;;
  *'getprop sys.boot_completed')
    if [[ "$FAILURE" != not-booted ]] && grep -q '^{' "$EVENTS"; then echo 1; fi ;;
  *'logcat -v threadtime')
    if [[ -n "${DEVICE_LOG:-}" ]]; then cat "$DEVICE_LOG"
    else echo '01-01 10:00:00.000 690 730 I ActivityManager: Start proc 1:dev.baukit.test/u0a1'
    fi ;;
  *logcat*)
    if [[ "$FAILURE" == health ]]; then echo 'am_anr: [0,123,com.android.systemui,1,reason]'; fi ;;
  *'dumpsys activity lastanr')
    if [[ "$FAILURE" == health ]]; then
      printf 'ANR in com.android.systemui\nPID: 123\n'
      printf 'Reason: Input dispatching timed out\nprivate stack frame\n'
    fi ;;
  *'get-state')
    if [[ -f "$ATTACHED" ]]; then echo device; else exit 1; fi ;;
  *'pidof com.android.systemui') echo 321 ;;
  *'shell pidof '*) echo 9999 ;;
  *'dumpsys activity service com.android.systemui/.keyguard.KeyguardService')
    [[ "$FAILURE" == systemui-stuck ]] ||
      echo 'SERVICE com.android.systemui/.keyguard.KeyguardService 1 pid=321' ;;
  *'dumpsys window displays')
    focus='Window{1 u0 com.android.launcher3/.Launcher}'
    anr='Window{8dbc30a u0 Application Not Responding: com.android.systemui}'
    case "$FAILURE" in
      anr-dialog) grep -q CLOSE_SYSTEM_DIALOGS "$EVENTS" || focus="$anr" ;;
      anr-after-settle) ! grep -q 'cat /proc/stat' "$EVENTS" || focus="$anr" ;;
    esac
    echo "  mCurrentFocus=$focus" ;;
  *'dumpsys input_method')
    if [[ "$FAILURE" == keyboard ]]; then echo '  mIsInputViewShown=false mStatusIcon=0'
    else echo '  mIsInputViewShown=true mStatusIcon=0'; fi ;;
  *'cat /proc/stat') printf 'cpu  10 0 10 80 0 0 0 0 0 0\ncpu0 10 0 10 80 0 0 0 0 0 0\n' ;;
  *'ip -4 route get 10.0.2.2')
    if [[ "$FAILURE" != wifi ]]; then
      echo '10.0.2.2 dev wlan0 src 10.0.2.16 uid 0'
    else
      echo '10.0.2.2 dev eth0 src 10.0.2.15 uid 0'
    fi ;;
  *'cmd wifi status') echo 'Wifi is enabled'; echo 'Wifi is not connected' ;;
  *'emu avd snapshot save '*)
    [[ "$FAILURE" != snapshot-save ]] || { echo 'KO: Device does not support snapshots'; exit 0; }
    avd="$(cat "$EVENTS.avd-${2#emulator-}" 2>/dev/null || echo test-qa)"
    mkdir -p "$ANDROID_AVD_HOME/$avd.avd/snapshots/${@: -1}"
    echo OK ;;
esac
exit 0
""",
        )
        self.executable(
            self.tools / "docker",
            r"""
printf 'docker %s\n' "$*" >> "$EVENTS"
[[ "$FAILURE" != compose ]] || exit 10
""",
        )
        self.executable(
            self.sdk / "emulator/emulator",
            """
python3 - <<'RENDERER'
import json, os
from pathlib import Path
with Path(os.environ['EVENTS']).open('a') as output:
    configuration = Path('SwiftShader.ini').read_text()
    threads = os.environ['LP_NUM_THREADS']
    output.write(json.dumps({'configuration': configuration, 'threads': threads}) + '\\n')
RENDERER
"""
            + RUN_UNTIL_KILLED,
        )

    def executable(self, path, body):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("#!/usr/bin/env bash\nset -eu\n" + body)
        path.chmod(0o755)

    def owned(self):
        (self.state / "android-owned").touch()
        (self.state / "android-serial").write_text("emulator-5556\n")
        self.attached.touch()
        self.emulator = fake_emulator(self, "test-qa", 5556)
        (self.state / "android-emulator-5556.pid").write_text(f"{self.emulator.pid}\n")

    def run_script(self, name, action, **environment):
        return run_process(
            ["bash", str(self.scripts / name), action],
            env={**self.environment, **environment},
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=HANG_WATCHDOG_SECONDS,
            check=False,
        )

    def test_failed_cleanup_retains_ownership_and_reports_failure(self):
        for failure, code in (
            ("devices", 7),
            ("avd", 124),
            ("foreign", 124),
            ("kill", 124),
            ("disconnect", 124),
            ("compose", 10),
        ):
            with self.subTest(failure=failure):
                self.owned()
                self.events.unlink(missing_ok=True)
                result = self.run_script("android-env.sh", "stop", FAILURE=failure)
                self.assertEqual(result.returncode, code, result.stdout + result.stderr)
                self.assertTrue((self.state / "android-owned").exists())
                self.assertTrue((self.state / "android-serial").exists())
                self.assertIn("ownership state was kept", result.stderr)
                self.assertNotIn("Android environment stopped", result.stdout)
                self.assertNotIn(
                    "disposable services stopped", result.stdout if failure == "compose" else ""
                )
                self.assertIn("down --volumes", self.events.read_text())
                if failure in ("avd", "foreign"):
                    self.assertNotIn("emu kill", self.events.read_text())

    def test_missing_sdk_preserves_ownership(self):
        self.owned()
        result = self.run_script("android-env.sh", "stop", ANDROID_HOME="", ANDROID_SDK_ROOT="")
        self.assertEqual(result.returncode, 1)
        self.assertTrue((self.state / "android-owned").exists())
        self.assertIn("cannot locate", result.stderr)

    def test_stale_ownership_is_cleared_without_killing_a_device(self):
        self.owned()
        self.attached.unlink()
        self.emulator.kill()
        self.emulator.wait()
        result = self.run_script("android-env.sh", "stop")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.state / "android-owned").exists())
        self.assertFalse((self.state / "android-serial").exists())
        self.assertNotIn("emu kill", self.events.read_text())

    def test_successful_cleanup_waits_for_disconnection(self):
        self.owned()
        result = self.run_script("android-env.sh", "stop")
        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text()
        self.assertGreater(events.rindex("adb devices"), events.index("emu kill"))
        self.assertFalse((self.state / "android-owned").exists())

    def prepare_start(self):
        self.executable(self.scripts / "services.sh", 'echo "services $*" >> "$EVENTS"\n')
        apk = self.mobile / "android/app/build/outputs/apk/debug/app-debug.apk"
        apk.parent.mkdir(parents=True, exist_ok=True)
        apk.touch()

    def test_restart_refreshes_devices_and_bounds_renderer_threads(self):
        self.prepare_start()
        for threads in ("2", "4"):
            with self.subTest(threads=threads):
                self.owned()
                self.events.unlink(missing_ok=True)
                result = self.run_script(
                    "android-env.sh",
                    "start",
                    **({} if threads == "2" else {"BAUKIT_QA_RENDERER_THREADS": threads}),
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                events = self.events.read_text().splitlines()
                kill = next(i for i, event in enumerate(events) if "emu kill" in event)
                start = events.index("services start")
                self.assertIn("adb devices", events[kill + 1 : start])
                configuration = next(json.loads(event) for event in events if event.startswith("{"))
                self.assertEqual(configuration["threads"], threads)
                self.assertEqual(
                    configuration["configuration"],
                    f"[Processor]\nThreadCount={threads}\n[Testing]\nDisableServer=1\n",
                )
                boot = next(i for i, event in enumerate(events) if "getprop" in event)
                health = next(i for i, event in enumerate(events) if "logcat" in event)
                install = next(i for i, event in enumerate(events) if "install -r" in event)
                self.assertLess(boot, health)
                self.assertLess(health, install)
                stopped = self.run_script("android-env.sh", "stop")
                self.assertEqual(stopped.returncode, 0, stopped.stderr)
                self.assertFalse((self.state / "renderer").exists())

    def test_start_launches_main_activity_and_waits_for_it(self):
        self.prepare_start()
        result = self.run_script("android-env.sh", "start")
        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text().splitlines()
        launch = "adb -s emulator-5556 shell am start -n dev.baukit.test/.MainActivity -W"
        self.assertIn(launch, events)
        install = next(i for i, event in enumerate(events) if "install -r" in event)
        self.assertLess(install, events.index(launch))
        self.assertFalse(any("monkey" in event for event in events))

    def test_failed_activity_launch_does_not_report_ready(self):
        self.prepare_start()
        result = self.run_script("android-env.sh", "start", FAILURE="launch")
        self.assertEqual(result.returncode, 17, result.stderr)
        self.assertIn("Error: Activity class does not exist.", result.stderr)
        self.assertNotIn("Android app ready", result.stdout)

    def test_invalid_renderer_limits_fail_before_starting_services(self):
        self.prepare_start()
        for threads in ("0", "-1", "1.5", "four"):
            with self.subTest(threads=threads):
                result = self.run_script(
                    "android-env.sh", "start", BAUKIT_QA_RENDERER_THREADS=threads
                )
                self.assertEqual(result.returncode, 2)
                self.assertIn("must be a positive integer", result.stderr)
                self.assertFalse(self.events.exists())

    def test_unhealthy_boot_stops_the_emulator_it_started_and_does_not_install(self):
        self.prepare_start()
        result = self.run_script("android-env.sh", "start", FAILURE="health")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("system process is unhealthy: com.android.systemui", result.stderr)
        self.assert_health_evidence(result)
        self.assertEqual(self.events.read_text().splitlines()[-1], "adb devices")
        self.assertFalse((self.state / "android-owned").exists())
        self.assertNotIn("install -r", self.events.read_text())

    def test_live_flows_recheck_health_before_maestro(self):
        self.owned()
        (self.mobile / ".maestro").mkdir()
        self.executable(self.tools / "maestro", 'echo maestro >> "$EVENTS"\n')
        result = self.run_script("run-maestro.sh", "android", FAILURE="health")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assert_health_evidence(result)
        self.assertNotIn("maestro", self.events.read_text())

    def test_the_keyboard_opens_on_every_device_before_the_first_flow(self):
        result = self.sharded('echo maestro >> "$EVENTS"\n')
        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text().splitlines()
        first_flow = events.index("maestro")
        for serial in ("emulator-5556", "emulator-5558"):
            search = f"adb -s {serial} shell am start -a android.settings.APP_SEARCH_SETTINGS"
            home = f"adb -s {serial} shell input keyevent KEYCODE_HOME"
            self.assertLess(events.index(search), events.index(home))
            self.assertLess(events.index(home), first_flow)

    def test_a_keyboard_that_never_opens_fails_the_run_before_maestro(self):
        result = self.sharded(
            'echo maestro >> "$EVENTS"\n',
            FAILURE="keyboard",
            BAUKIT_QA_KEYBOARD_TIMEOUT_SECONDS="0.2",
        )
        self.assertEqual(result.returncode, 124, result.stderr)
        self.assertIn("the keyboard did not open on emulator-5556 within 0.2 s", result.stderr)
        self.assertNotIn("maestro", self.events.read_text().splitlines())
        self.assertTrue((self.mobile / "maestro-debug/logcat-emulator-5556.txt").is_file())

    def test_first_boot_is_cold_and_saves_a_snapshot_later_boots_load(self):
        self.prepare_start()
        for expected in ("-no-snapshot-load", "-snapshot baukit-clean"):
            with self.subTest(expected=expected):
                self.events.unlink(missing_ok=True)
                self.executable(
                    self.sdk / "emulator/emulator",
                    '{ flock 9; printf \'{"args": "%s"}\\n\' "$*" >> "$EVENTS"; } '
                    '9>"$EVENTS.lock"\n' + RUN_UNTIL_KILLED,
                )
                result = self.run_script("android-env.sh", "start")
                self.assertEqual(result.returncode, 0, result.stderr)
                events = self.events.read_text().splitlines()
                launch = next(
                    json.loads(event)["args"] for event in events if event.startswith("{")
                )
                self.assertIn(expected, launch)
                self.assertIn("-no-snapshot-save", launch)
                saved = [
                    i for i, event in enumerate(events) if "snapshot save baukit-clean" in event
                ]
                if expected == "-no-snapshot-load":
                    health = next(i for i, event in enumerate(events) if "lastanr" in event)
                    self.assertEqual(len(saved), 1)
                    self.assertLess(health, saved[0])
                else:
                    self.assertEqual(saved, [])
                self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)

    def test_snapshot_settles_clears_logcat_and_replaces_stale_or_unfinished_snapshots(self):
        self.prepare_start()
        avd = self.root / "avd/test-qa.avd"
        self.assertEqual(self.run_script("android-env.sh", "start").returncode, 0)
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)
        ready = next(avd.glob("*.ready"))
        ready.unlink()
        name = ready.stem
        self.events.unlink()
        (avd / "snapshots/baukit-clean").mkdir()
        (avd / "baukit-clean-000000000000.ready").touch()
        (avd / "snapshots" / name / "partial").touch()
        result = self.run_script("android-env.sh", "start")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"qa: saved quick-boot snapshot {name}", result.stdout)
        self.assertEqual(sorted(path.name for path in (avd / "snapshots").iterdir()), [name])
        self.assertEqual(sorted(path.name for path in avd.glob("*.ready")), [f"{name}.ready"])
        self.assertFalse((avd / "snapshots" / name / "partial").exists())
        events = self.events.read_text().splitlines()
        order = [
            next(i for i, event in enumerate(events) if marker in event)
            for marker in (
                "bg-dexopt-job",
                "cat /proc/stat",
                "logcat -b all -c",
                f"snapshot save {name}",
            )
        ]
        self.assertEqual(order, sorted(order))
        self.assertGreater(
            order[1], max(i for i, event in enumerate(events[: order[0]]) if "lastanr" in event)
        )
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)

    def test_a_refused_snapshot_save_fails_the_start_and_leaves_no_ready_mark(self):
        self.prepare_start()
        start = self.run_script("android-env.sh", "start", FAILURE="snapshot-save")
        self.assertNotEqual(start.returncode, 0, start.stdout)
        self.assertIn("KO: Device does not support snapshots", start.stderr)
        self.assertEqual(list((self.root / "avd").glob("*/*.ready")), [])

    def crashing_emulator(self, crashes):
        self.executable(
            self.sdk / "emulator/emulator",
            f"""
launches="$(cat "$EVENTS.launches" 2>/dev/null || echo 0)"
echo $((launches + 1)) > "$EVENTS.launches"
if ((launches < {crashes})); then echo "segfault $launches"; exit 139; fi
printf '{{"args": "%s"}}\\n' "$*" >> "$EVENTS"
""",
        )

    def test_an_emulator_that_exits_before_boot_is_relaunched_once(self):
        self.prepare_start()
        self.crashing_emulator(1)
        result = self.run_script("android-env.sh", "start", BAUKIT_QA_ANDROID_EMULATORS="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        relaunch = "relaunching emulator-5556 once"
        self.assertIn(relaunch, result.stderr)
        self.assertEqual(Path(f"{self.events}.launches").read_text().strip(), "2")
        self.assertEqual((self.state / "android-serial").read_text(), "emulator-5556\n")
        self.assertIn("segfault 0", (self.state / "android-emulator.log.crashed").read_text())
        self.assertIn("emulator-5556 exited with status 139 (SIGSEGV)", result.stderr)
        self.assertIn("\nsegfault 0\n", result.stderr)
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)

    def test_a_snapshot_that_the_emulator_refuses_is_replaced(self):
        self.prepare_start()
        self.executable(
            self.sdk / "emulator/emulator",
            f"""
echo "$*" >> "$EVENTS.launches"
if [[ " $* " == *" -snapshot "* && -e "$EVENTS.refuse" ]]; then
  while [[ "$1" != -snapshot ]]; do shift; done
  snapshot="$2"
{REFUSED_SNAPSHOT}
fi
echo '{{}}' >> "$EVENTS"
"""
            + RUN_UNTIL_KILLED,
        )
        launches = Path(f"{self.events}.launches")

        def start():
            launches.unlink(missing_ok=True)
            self.events.unlink(missing_ok=True)
            result = self.run_script("android-env.sh", "start", BAUKIT_QA_ANDROID_EMULATORS="1")
            self.assertEqual(result.returncode, 0, result.stderr)
            saved = self.events.read_text().count("snapshot save")
            self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)
            return (
                [" -snapshot " in line for line in launches.read_text().splitlines()],
                saved,
                result,
            )

        launched, saved, first = start()
        self.assertEqual((launched, saved), ([False], 1))
        self.assertIn("qa: booting cold, because there is no snapshot baukit-clean-", first.stdout)
        Path(f"{self.events}.refuse").touch()
        launched, saved, refused = start()
        self.assertEqual((launched, saved), ([True], 1))
        self.assertIn("(different AVD configuration) and booted from scratch", refused.stderr)
        Path(f"{self.events}.refuse").unlink()
        self.assertEqual(start()[:2], ([True], 0))

    def test_a_system_ui_that_never_answers_fails_the_start(self):
        self.prepare_start()
        result = self.run_script(
            "android-env.sh",
            "start",
            FAILURE="systemui-stuck",
            BAUKIT_QA_ANDROID_EMULATORS="1",
            BAUKIT_QA_IDLE_TIMEOUT_SECONDS="2",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("the system UI of emulator-5556 was not ready after 2 s", result.stderr)

    def test_more_shards_than_emulators_stop_the_start_before_the_boot(self):
        self.prepare_start()
        hooks = self.scripts / "local.sh"
        hooks.write_text("qa_maestro_shards=(a.yaml b.yaml c.yaml)\n")
        for environment in (
            {"BAUKIT_QA_ANDROID_EMULATORS": "2"},
            {
                "BAUKIT_QA_ANDROID_EMULATORS": "3",
                "BAUKIT_GATE_STEP": "android-boot",
                "BAUKIT_GATE_EMULATOR_CORES_GRANTED": "4",
            },
        ):
            with self.subTest(environment):
                result = self.run_script("android-env.sh", "start", **environment)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(
                    "declares 3 Maestro shards, but only 2 Android emulators would start",
                    result.stderr,
                )
                self.assertIn("BAUKIT_QA_ANDROID_EMULATORS=3", result.stderr)
                self.assertIn("qa_maestro_flows hook", result.stderr)
                self.assertNotIn(
                    "emulator", self.events.read_text() if self.events.exists() else ""
                )

    def test_a_snapshot_that_kills_the_emulator_is_replaced(self):
        self.prepare_start()
        self.executable(
            self.sdk / "emulator/emulator",
            """
echo "$*" >> "$EVENTS.launches"
[[ " $* " != *" -snapshot "* || ! -e "$EVENTS.broken" ]] || exit 134
printf '{"args": "%s"}\\n' "$*" >> "$EVENTS"
"""
            + RUN_UNTIL_KILLED,
        )
        launches = Path(f"{self.events}.launches")

        def start():
            launches.unlink(missing_ok=True)
            self.events.unlink(missing_ok=True)
            result = self.run_script("android-env.sh", "start", BAUKIT_QA_ANDROID_EMULATORS="1")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)
            return [" -snapshot " in line for line in launches.read_text().splitlines()]

        self.assertEqual(start(), [False])
        self.assertEqual(start(), [True])
        Path(f"{self.events}.broken").touch()
        self.assertEqual(start(), [True, False])
        Path(f"{self.events}.broken").unlink()
        self.assertEqual(start(), [True])

    def test_a_snapshot_emulator_that_dies_after_the_boot_loses_its_snapshot(self):
        self.prepare_start()
        self.executable(
            self.sdk / "emulator/emulator",
            """
echo "$*" >> "$EVENTS.launches"
printf '{"args": "%s"}\\n' "$*" >> "$EVENTS"
"""
            + RUN_UNTIL_KILLED,
        )
        launches = Path(f"{self.events}.launches")
        starts_explained = []

        def run(dies):
            launches.unlink(missing_ok=True)
            result = self.run_script("android-env.sh", "start", BAUKIT_QA_ANDROID_EMULATORS="1")
            self.assertEqual(result.returncode, 0, result.stderr)
            if dies:
                pid = int((self.state / "android-emulator-5556.pid").read_text())
                end_process(pid)
            stop = self.run_script("android-env.sh", "stop")
            self.assertEqual(stop.returncode, 0, stop.stderr)
            self.assertEqual("ended by itself" in stop.stderr, dies)
            starts_explained.append("because the emulator with snapshot" in result.stdout)
            return " -snapshot " in launches.read_text()

        self.assertFalse(run(dies=False))
        self.assertTrue(run(dies=False))
        self.assertTrue(run(dies=True))
        self.assertFalse(run(dies=False))
        self.assertEqual(starts_explained, [False, False, False, True])

    def test_an_occupied_console_port_stops_the_start_before_the_emulator_launches(self):
        self.prepare_start()
        self.crashing_emulator(0)
        listen_on(self.root / "proc", 5556)
        result = self.run_script("android-env.sh", "start", BAUKIT_QA_ANDROID_EMULATORS="1")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("127.0.0.1:5556, the console port of emulator-5556", result.stderr)
        self.assertIn("BAUKIT_QA_ANDROID_PORT", result.stderr)
        self.assertFalse(Path(f"{self.events}.launches").exists())

    def test_an_emulator_that_exits_twice_before_boot_fails_the_start(self):
        self.prepare_start()
        self.crashing_emulator(2)
        result = self.run_script("android-env.sh", "start", BAUKIT_QA_ANDROID_EMULATORS="1")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(result.stderr.count("relaunching emulator-5556 once"), 1)
        self.assertIn("Android emulator emulator-5556 did not boot", result.stderr)
        self.assertEqual(Path(f"{self.events}.launches").read_text().strip(), "2")

    def test_a_boot_timeout_is_not_relaunched(self):
        self.prepare_start()
        self.executable(
            self.sdk / "emulator/emulator",
            'echo launch >> "$EVENTS.launches"\n' + HANG,
        )
        result = self.run_script(
            "android-env.sh",
            "start",
            BAUKIT_QA_ANDROID_EMULATORS="1",
            BAUKIT_QA_BOOT_TIMEOUT_SECONDS="1",
            BAUKIT_QA_POLL_SECONDS="0.1",
        )
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertNotIn("relaunching", result.stderr)
        self.assertIn("did not boot", result.stderr)
        self.assertEqual(Path(f"{self.events}.launches").read_text(), "launch\n")

    def test_emulators_keep_the_default_network_without_android_wifi(self):
        self.prepare_start()
        self.executable(
            self.sdk / "emulator/emulator",
            '{ flock 9; printf \'{"args": "%s"}\\n\' "$*" >> "$EVENTS"; } 9>"$EVENTS.lock"\n',
        )
        result = self.run_script("android-env.sh", "start", FAILURE="wifi")
        self.assertEqual(result.returncode, 0, result.stderr)
        events = self.events.read_text()
        self.assertIn('"args": "-avd', events)
        self.assertIn("-feature -Vulkan ", events)
        self.assertNotIn("WiFiPacketStream", events)
        self.assertNotIn("svc wifi", events)
        self.assertNotIn("route get", events)
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)

    def test_emulators_launch_without_wifi_packet_stream_and_wait_for_the_wifi_route(self):
        self.prepare_start()
        self.executable(
            self.sdk / "emulator/emulator",
            '{ flock 9; printf \'{"args": "%s"}\\n\' "$*" >> "$EVENTS"; } 9>"$EVENTS.lock"\n',
        )
        result = self.run_script("android-env.sh", "start", BAUKIT_QA_ANDROID_WIFI="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertRegex(result.stderr, r"qa: emulator-\d+ has a Wi-Fi route after \d+ s")
        events = self.events.read_text().splitlines()
        launches = [json.loads(event)["args"] for event in events if event.startswith("{")]
        self.assertTrue(launches)
        for launch in launches:
            self.assertIn("-feature -Vulkan,-WiFiPacketStream", launch)
        route = next(i for i, event in enumerate(events) if "route get 10.0.2.2" in event)
        self.assertLess(
            next(i for i, event in enumerate(events) if "svc wifi enable" in event), route
        )
        self.assertLess(
            route, next(i for i, event in enumerate(events) if "snapshot save" in event)
        )
        self.assertEqual(self.run_script("android-env.sh", "stop").returncode, 0)

    def test_missing_wifi_route_fails_the_start(self):
        self.prepare_start()
        result = self.run_script(
            "android-env.sh",
            "start",
            FAILURE="wifi",
            BAUKIT_QA_WIFI_TIMEOUT_SECONDS="0.2",
            BAUKIT_QA_ANDROID_WIFI="true",
        )
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("has no Wi-Fi route to 10.0.2.2; offline flows need Wi-Fi", result.stderr)
        self.assertIn("qa: last route: 10.0.2.2 dev eth0", result.stderr)
        self.assertIn("qa: Wi-Fi status: Wifi is enabled | Wifi is not connected", result.stderr)
        self.assertNotIn("snapshot save", self.events.read_text())
        self.run_script("android-env.sh", "stop")

    def test_boot_waits_for_systemui_idle_before_health(self):
        self.prepare_start()
        result = self.run_script("android-env.sh", "start")
        self.assertEqual(result.returncode, 0, result.stderr)
        events = [
            event for event in self.events.read_text().splitlines() if "emulator-5556" in event
        ]
        events = events[: next(i for i, event in enumerate(events) if "snapshot save" in event)]
        boot = next(i for i, event in enumerate(events) if "getprop" in event)
        idle = [i for i, event in enumerate(events) if "dumpsys window displays" in event]
        health = next(i for i, event in enumerate(events) if "logcat" in event)
        settle = next(i for i, event in enumerate(events) if "cat /proc/stat" in event)
        self.assertGreaterEqual(len([i for i in idle if i < health]), 3)
        self.assertLess(boot, idle[0])
        self.assertGreaterEqual(len([i for i in idle if i > settle]), 3)

    def test_port_comes_from_manifest_and_environment_overrides_it(self):
        self.prepare_start()
        manifest_port = free_console_ports(2)
        override_port = free_console_ports(2, manifest_port + 2 * PORTS_PER_EMULATOR)
        (self.root / "baukit.toml").write_text(
            f"[quality]\nandroid_emulator_port = {manifest_port}\n"
        )
        for environment, port in (
            ({}, manifest_port),
            ({"BAUKIT_QA_ANDROID_PORT": str(override_port)}, override_port),
        ):
            serial = f"emulator-{port}"
            with self.subTest(serial=serial):
                self.events.unlink(missing_ok=True)
                result = self.run_script("android-env.sh", "start", **environment)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(
                    (self.state / "android-serial").read_text(), f"{serial}\nemulator-{port + 2}\n"
                )
                self.assertIn(f"adb -s {serial} install -r", self.events.read_text())
                self.attached.touch()
                self.run_script("android-env.sh", "stop")

    def sharded(self, maestro, **environment):
        (self.state / "android-owned").touch()
        (self.state / "android-serial").write_text("emulator-5556\nemulator-5558\n")
        self.attached.touch()
        flows = self.mobile / ".maestro"
        flows.mkdir()
        for name in ("config.yaml", "a-first.yaml", "b-second.yaml", "c-third.yaml"):
            (flows / name).write_text("appId: test\n")
        self.executable(self.tools / "maestro", maestro)
        return self.run_script("run-maestro.sh", "android", **environment)

    def test_maestro_shards_flows_across_every_emulator(self):
        result = self.sharded('echo "maestro $*" >> "$EVENTS"\n')
        self.assertEqual(result.returncode, 0, result.stderr)
        runs = sorted(
            event for event in self.events.read_text().splitlines() if event.startswith("maestro")
        )
        first = "maestro --host localhost --port 5557 --driver-host-port 7002 test "
        second = "maestro --host localhost --port 5559 --driver-host-port 7003 test "
        self.assertEqual(
            [(run.partition("test ")[0] + "test ", run.rpartition(" ")[2]) for run in runs],
            [
                (first, ".maestro/a-first.yaml"),
                (first, ".maestro/c-third.yaml"),
                (second, ".maestro/b-second.yaml"),
            ],
        )
        self.assertNotIn("--shard-split", "\n".join(runs))
        events = self.events.read_text()
        for serial in ("emulator-5556", "emulator-5558"):
            self.assertIn(f"adb -s {serial} shell dumpsys activity lastanr", events)

    def test_a_failed_flow_of_a_sharded_run_does_not_stop_the_others(self):
        result = self.sharded(
            'echo "maestro ${*: -1}" >> "$EVENTS"\n[[ "${*: -1}" != *a-first.yaml ]] || exit 7\n'
        )
        self.assertEqual(result.returncode, 7, result.stderr)
        self.assertIn("maestro .maestro/c-third.yaml", self.maestro_runs())

    def test_sharded_run_stops_when_an_emulator_dies(self):
        result = self.sharded(
            'rm -f "$ATTACHED"\n' + HANG + '\necho finished >> "$EVENTS"\n',
            BAUKIT_QA_DETACH_GRACE_SECONDS="1",
        )
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn(
            "died during the sharded run; adb has not listed it as a device for 1 s", result.stderr
        )
        self.assertNotIn("finished", self.events.read_text())

    def test_sharded_run_survives_a_detach_shorter_than_the_grace(self):
        # Probes run one after another, so once a second get-state starts after the removal, the
        # first one has finished and seen the emulator missing. The detach then lasts one observed
        # miss however slow the host is, well inside the default grace.
        result = self.sharded(
            'probes() { grep -c " get-state$" "$EVENTS" || true; }\n'
            'rm -f "$ATTACHED"\nbefore=$(probes)\n'
            'until (( $(probes) >= before + 2 )); do kill -0 "$TEST_RUNNER_PID"; sleep 0.05; done\n'
            'touch "$ATTACHED"\nsleep 0.5\necho finished >> "$EVENTS"\n',
            BAUKIT_QA_DETACH_GRACE_SECONDS="30",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("died", result.stderr)
        self.assertIn("finished", self.events.read_text())

    def test_detach_grace_must_be_a_non_negative_integer(self):
        self.flows("a-first.yaml")
        self.executable(self.tools / "maestro", 'echo maestro >> "$EVENTS"\n')
        for value in ("-1", "1.5", "soon"):
            with self.subTest(value=value):
                result = self.run_script(
                    "run-maestro.sh", "android", BAUKIT_QA_DETACH_GRACE_SECONDS=value
                )
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(
                    "BAUKIT_QA_DETACH_GRACE_SECONDS must be a non-negative integer", result.stderr
                )
        self.assertFalse(self.events.exists() and "maestro" in self.events.read_text())

    def test_maestro_stops_when_the_emulator_dies_between_flows(self):
        self.owned()
        flows = self.mobile / ".maestro"
        flows.mkdir()
        for name in ("a-first.yaml", "b-second.yaml", "c-third.yaml"):
            (flows / name).write_text("appId: test\n")
        self.executable(
            self.tools / "maestro", 'echo "maestro ${*: -1}" >> "$EVENTS"\nrm -f "$ATTACHED"\n'
        )
        result = self.run_script("run-maestro.sh", "android", BAUKIT_QA_DETACH_GRACE_SECONDS="0")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("emulator-5556 is not listed on adb after 0 s", result.stderr)
        self.assertIn("emulator emulator-5556 died before b-second.yaml", result.stderr)
        runs = [
            event for event in self.events.read_text().splitlines() if event.startswith("maestro")
        ]
        self.assertEqual(runs, ["maestro .maestro/a-first.yaml"])

    def maestro_runs(self):
        return [
            event for event in self.events.read_text().splitlines() if event.startswith("maestro")
        ]

    def test_direct_port_maestro_ignores_foreign_offline_transports(self):
        self.flows("a-first.yaml", "b-second.yaml")
        foreign = self.root / "foreign"
        self.executable(
            self.tools / "maestro", f'echo "maestro ${{*: -1}}" >> "$EVENTS"\necho 2 > {foreign}\n'
        )
        foreign.write_text("forever\n")
        result = self.run_script("run-maestro.sh", "android")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("waiting for emulator-5700", result.stderr)
        self.assertEqual(
            self.maestro_runs(), ["maestro .maestro/a-first.yaml", "maestro .maestro/b-second.yaml"]
        )

    def test_a_foreign_transport_blocks_remote_device_runs_that_never_get_ready(self):
        self.flows("a-first.yaml")
        (self.state / "android-serial").write_text("127.0.0.1:15555\n")
        self.executable(self.tools / "maestro", 'echo maestro >> "$EVENTS"\n')
        (self.root / "foreign").write_text("forever\n")
        result = self.run_script(
            "run-maestro.sh",
            "android",
            BAUKIT_QA_BOOT_TIMEOUT_SECONDS="1",
            BAUKIT_QA_POLL_SECONDS="0.1",
        )
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn(
            "qa: adb still lists emulator-5700 (offline, not this run's) after 1 s;", result.stderr
        )
        self.assertIn("qa: a-first.yaml did not start; adb is not ready for Maestro", result.stderr)
        self.assertEqual(self.maestro_runs(), [])

    def test_an_emulator_back_on_adb_within_the_grace_runs_the_next_flow(self):
        self.flows("a-first.yaml", "b-second.yaml")
        self.executable(
            self.tools / "maestro",
            'echo "maestro ${*: -1}" >> "$EVENTS"\nrm -f "$ATTACHED"\n'
            '(sleep 1; touch "$ATTACHED") > /dev/null 2>&1 &\n',
        )
        result = self.run_script(
            "run-maestro.sh",
            "android",
            BAUKIT_QA_DETACH_GRACE_SECONDS="5",
            BAUKIT_QA_POLL_SECONDS="0.1",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("died", result.stderr)
        self.assertEqual(len(self.maestro_runs()), 2)

    def test_the_sharded_run_ignores_foreign_offline_transports_on_direct_ports(self):
        (self.root / "foreign").write_text("forever\n")
        result = self.sharded('echo "maestro $*" >> "$EVENTS"\n')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("waiting for emulator-5700", result.stderr)
        self.assertEqual(len(self.maestro_runs()), 3)

    def test_a_not_connected_failure_reports_the_transports_adb_lists(self):
        self.flows("a-first.yaml")
        self.executable(
            self.tools / "maestro",
            f"echo forever > {self.root / 'foreign'}\n"
            "echo 'Device emulator-5556 was requested, but it is not connected.'\nexit 1\n",
        )
        result = self.run_script("run-maestro.sh", "android")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn(
            "qa: adb now reports emulator-5700 (offline, not this run's); Maestro reports",
            result.stderr,
        )

    def test_maestro_runs_every_flow_once_while_attached(self):
        self.owned()
        flows = self.mobile / ".maestro"
        flows.mkdir()
        for name in ("config.yaml", "a-first.yaml", "b-second.yml"):
            (flows / name).write_text("appId: test\n")
        self.executable(self.tools / "maestro", 'echo "maestro ${*: -1}" >> "$EVENTS"\n')
        result = self.run_script("run-maestro.sh", "android")
        self.assertEqual(result.returncode, 0, result.stderr)
        runs = [
            event for event in self.events.read_text().splitlines() if event.startswith("maestro")
        ]
        self.assertEqual(runs, ["maestro .maestro/a-first.yaml", "maestro .maestro/b-second.yml"])

    def flows(self, *names):
        self.owned()
        flows = self.mobile / ".maestro"
        flows.mkdir()
        for name in names:
            (flows / name).write_text("appId: test\n")

    def run_watched(self, maestro):
        self.executable(self.tools / "maestro", maestro)
        return run_process(
            ["bash", str(self.scripts / "run-maestro.sh"), "android"],
            env={
                **self.environment,
                "BAUKIT_QA_MAESTRO_STALL_SECONDS": "1",
                "BAUKIT_QA_POLL_SECONDS": "0.1",
            },
            capture_output=True,
            text=True,
            timeout=HANG_WATCHDOG_SECONDS,
            check=False,
        )

    def test_a_flow_without_progress_is_stopped_and_keeps_its_debug_output(self):
        self.flows("a-first.yaml", "b-second.yaml")
        child = self.root / "child"
        result = self.run_watched(f"""
echo "maestro ${{*: -1}}" >> "$EVENTS"
debug="${{*: -2:1}}"
[[ "${{*: -1}}" == .maestro/a-first.yaml ]] || exit 0
echo "Launch app" && touch "$debug/screenshot-1.png"
{HANG} &
echo $! > {child}
wait
""")
        self.assertEqual(result.returncode, 124, result.stdout + result.stderr)
        self.assertIn(
            "qa: a-first.yaml made no progress for 1 s; stopped it and kept", result.stderr
        )
        self.assertIn("Launch app", result.stdout)
        debug = self.mobile / "maestro-debug"
        self.assertTrue((debug / "screenshot-1.png").exists())
        self.assertIn("Launch app", (debug / "maestro-output-a-first.log").read_text())
        runs = [
            event for event in self.events.read_text().splitlines() if event.startswith("maestro")
        ]
        self.assertEqual(runs, ["maestro .maestro/a-first.yaml"])
        alive = run_process(
            ["kill", "-0", child.read_text().strip()], capture_output=True, check=False
        )
        self.assertNotEqual(alive.returncode, 0)

    def test_a_slow_flow_that_keeps_making_progress_passes(self):
        self.flows("a-first.yaml")
        for progress in (
            'echo "step $step"',
            'touch "${*: -2:1}/commands-$step.json"',
            'logs="${*: -2:1}/.maestro/tests/run/flow/logs" && mkdir -p "$logs"\n'
            '  echo "command $step RUNNING" >> "$logs/maestro.log"',
        ):
            with self.subTest(progress=progress):
                result = self.run_watched(f"""
for step in $(seq 25); do
  {progress}
  sleep 0.1
done
echo finished >> "$EVENTS"
""")
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("finished", self.events.read_text())
                self.events.unlink()

    def test_a_sharded_run_without_progress_is_stopped(self):
        (self.state / "android-owned").touch()
        (self.state / "android-serial").write_text("emulator-5556\nemulator-5558\n")
        self.attached.touch()
        flows = self.mobile / ".maestro"
        flows.mkdir()
        for name in ("a-first.yaml", "b-second.yaml"):
            (flows / name).write_text("appId: test\n")
        result = self.run_watched(HANG)
        self.assertEqual(result.returncode, 124, result.stdout + result.stderr)
        self.assertIn("qa: a-first.yaml made no progress for 1 s", result.stderr)

    def flow_tree(self, tree):
        for name, body in tree.items():
            path = self.mobile / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(body)

    def test_a_declared_wait_widens_the_sharded_stall_window(self):
        (self.state / "android-owned").touch()
        (self.state / "android-serial").write_text("emulator-5556\nemulator-5558\n")
        self.attached.touch()
        self.flow_tree(
            {".maestro/a-smoke.yaml": "appId: test\n", ".maestro/b-perf.yaml": SEED_WAIT_FLOW}
        )
        self.executable(self.tools / "maestro", "exit 0\n")
        result = self.run_script("run-maestro.sh", "android")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "qa: extendedWaitUntil in .maestro/b-perf.yaml:7 may wait 600 s, so b-perf.yaml"
            " gets a 660 s stall window instead of 300 s",
            result.stderr,
        )

    def test_a_silent_flow_inside_its_declared_wait_is_not_stopped(self):
        self.owned()
        wait = "appId: test\n---\n- waitForAnimationToEnd:\n    timeout: 3000\n"
        self.flow_tree({".maestro/a-first.yaml": wait})
        result = self.run_watched('sleep 2\necho finished >> "$EVENTS"\n')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("finished", self.events.read_text())
        self.assertIn("so a-first.yaml gets a 63 s stall window instead of 1 s", result.stderr)

    def test_waits_inside_the_configured_window_keep_it(self):
        self.owned()
        self.executable(self.tools / "maestro", "exit 0\n")
        for milliseconds, message in (
            (240000, ""),
            (240001, "so a-first.yaml gets a 301 s stall window instead of 300 s"),
        ):
            with self.subTest(milliseconds=milliseconds):
                self.flow_tree(
                    {
                        ".maestro/a-first.yaml": "appId: test\n---\n- extendedWaitUntil:\n"
                        f"    visible: Ready\n    timeout: {milliseconds}\n"
                    }
                )
                result = self.run_script("run-maestro.sh", "android")
                self.assertEqual(result.returncode, 0, result.stderr)
                if message:
                    self.assertIn(message, result.stderr)
                else:
                    self.assertNotIn("stall window", result.stderr)

    def test_nested_run_flows_are_followed(self):
        self.owned()
        self.executable(self.tools / "maestro", "exit 0\n")
        self.flow_tree(
            {
                ".maestro/a-first.yaml": "appId: test\nonFlowStart:\n"
                "  - runFlow: ../.maestro-support/launch.yaml\n---\n"
                "- runFlow:\n    when:\n      platform: Android\n"
                "    file: ../.maestro-support/sign-in.yaml\n"
                "- runScript:\n    file: not-a-flow.js\n",
                ".maestro-support/launch.yaml": "appId: test\n---\n- launchApp\n",
                ".maestro-support/sign-in.yaml": "appId: test\n---\n- runFlow: 'seed.yaml'\n"
                "- extendedWaitUntil: {visible: Signed in, timeout: 30000}\n",
                ".maestro-support/seed.yaml": "appId: test\n---\n- runFlow: sign-in.yaml\n"
                "- extendedWaitUntil:\n    visible:\n      id: seeded\n    timeout: 600000\n",
            }
        )
        result = self.run_script("run-maestro.sh", "android")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "qa: extendedWaitUntil in .maestro-support/seed.yaml:7 may wait 600 s,"
            " so a-first.yaml gets a 660 s stall window instead of 300 s",
            result.stderr,
        )

    def test_an_unreadable_wait_fails_before_maestro_runs(self):
        self.owned()
        self.executable(self.tools / "maestro", 'echo maestro >> "$EVENTS"\n')
        wait = "appId: test\n---\n- extendedWaitUntil:\n    visible: Ready\n    timeout: {}\n"
        for body, message in (
            (wait.format("10s"), "timeout must be whole milliseconds, got '10s'"),
            (wait.format('"${WAIT}"'), "timeout must be whole milliseconds, got '${WAIT}'"),
            (wait.format("1.5"), "timeout must be whole milliseconds, got '1.5'"),
            ("appId: test\n---\n- runFlow: missing.yaml\n", "missing.yaml does not exist"),
            ("appId: test\n---\n- runFlow: ${FLOW}\n", "cannot follow runFlow ${FLOW}"),
        ):
            with self.subTest(body=body):
                self.flow_tree({".maestro/a-first.yaml": body})
                result = self.run_script("run-maestro.sh", "android")
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertRegex(result.stderr, r"qa: \.maestro/a-first\.yaml:\d+: ")
                self.assertIn(message, result.stderr)
                events = self.events.read_text() if self.events.exists() else ""
                self.assertNotIn("maestro", events)

    def test_stall_deadline_must_be_a_positive_integer(self):
        self.flows("a-first.yaml")
        self.executable(self.tools / "maestro", 'echo maestro >> "$EVENTS"\n')
        for value in ("0", "-1", "1.5", "soon"):
            with self.subTest(value=value):
                result = self.run_script(
                    "run-maestro.sh", "android", BAUKIT_QA_MAESTRO_STALL_SECONDS=value
                )
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(
                    "BAUKIT_QA_MAESTRO_STALL_SECONDS must be a positive integer", result.stderr
                )
        events = self.events.read_text() if self.events.exists() else ""
        self.assertNotIn("maestro", events)
        self.assertNotIn("logcat", events)

    def assert_health_evidence(self, result):
        event = "am_anr: [0,123,com.android.systemui,1,reason]"
        self.assertIn(event, result.stderr)
        self.assertIn("Reason: Input dispatching timed out", result.stderr)
        report = (self.state / "android-health.log").read_text()
        self.assertRegex(report, r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z emulator-5556 status=1\n")
        self.assertIn(event, report)
        self.assertIn("Reason: Input dispatching timed out", report)
        self.assertNotIn("private stack frame", report)

    def test_backend_invalid_pid_is_kept_and_compose_cleanup_is_attempted(self):
        (self.state / "backend.pid").write_text("invalid\n")
        result = self.run_script("services.sh", "stop")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertTrue((self.state / "backend.pid").exists())
        self.assertIn("down --volumes", self.events.read_text())
        self.assertNotIn("disposable services stopped", result.stdout)

    def test_backend_that_ignores_termination_keeps_its_pid(self):
        api = self.root / "backend/target/debug/api"
        self.executable(
            api,
            f'exec -a "$0" {sys.executable} -c "import signal,time; '
            "signal.signal(signal.SIGTERM, signal.SIG_IGN); "
            "print('ready', flush=True); time.sleep(60)\"\n",
        )
        process = start_process([str(api)], stdout=subprocess.PIPE, text=True)
        self.addCleanup(process.stdout.close)
        self.addCleanup(process.wait)
        self.addCleanup(lambda: process.kill() if process.poll() is None else None)
        self.assertEqual(process.stdout.readline().strip(), "ready")
        (self.state / "backend.pid").write_text(f"{process.pid}\n")
        self.executable(self.tools / "sleep", "exit 0\n")
        result = self.run_script("services.sh", "stop")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("did not stop", result.stderr)
        self.assertEqual((self.state / "backend.pid").read_text(), f"{process.pid}\n")
        self.assertIsNone(process.poll())

    def test_android_make_target_preserves_flow_and_cleanup_failures(self):
        recipes = []
        for path in (TEMPLATES / "Makefile", TEMPLATES.parents[1] / "backend/Makefile"):
            source = path.read_text()
            recipes.append(source[source.index("e2e-android:\n") : source.index("\ne2e-ios:")])
        self.executable(
            self.tools / "make",
            r"""
case "$*" in
  *qa-android-down*)
    python3 -c 'import signal, sys; sys.exit(signal.getsignal(15) == signal.SIG_IGN)' || exit 5
    exit "${DOWN_STATUS:-0}"
    ;;
  *e2e-android-live*) exit "${FLOW_STATUS:-0}" ;;
esac
""",
        )
        for recipe, flow, down, expected in (
            (recipe, flow, down, expected)
            for recipe in recipes
            for flow, down, expected in ((0, 0, 0), (7, 0, 7), (0, 9, 9))
        ):
            with self.subTest(recipe=recipe, flow=flow, down=down):
                (self.mobile / "Makefile").write_text(recipe)
                result = run_process(
                    [
                        "/usr/bin/make",
                        "--no-print-directory",
                        "-C",
                        str(self.mobile),
                        "e2e-android",
                        f"MAKE={self.tools / 'make'}",
                    ],
                    env={**self.environment, "FLOW_STATUS": str(flow), "DOWN_STATUS": str(down)},
                    capture_output=True,
                    text=True,
                    check=False,
                    timeout=HANG_WATCHDOG_SECONDS,
                )
                self.assertEqual(result.returncode, 0 if expected == 0 else 2, result.stderr)
                if expected:
                    self.assertIn(f"Error {expected}", result.stderr)
