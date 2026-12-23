import contextlib
import os
import shutil
import signal
import sys
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import patch

import test_android_qa as qa
from process_runner import run_process, start_process

FAKE_PRUEFSTAND = r"""
printf 'pruefstand %s url=%s\n' "$*" "$PRUEFSTAND_URL" >> "$EVENTS"
[[ "$1" == lease ]] || exit "${RELEASE_STATUS:-0}"
[[ -z "${LEASE_STATUS:-}" ]] || exit "$LEASE_STATUS"
for ((n = 1; n <= $5; n++)); do
  echo "ANDROID_SERIAL=10.0.0.$n:5555 LEASE_ID=lease-$n EXPIRES_AT=2026-11-24T12:00:00Z"
done
"""
FAKE_FORWARDING_PRUEFSTAND = r"""
printf 'pruefstand %s\n' "$*" >> "$EVENTS"
[[ -z "${LEASE_STATUS:-}" ]] || { echo "no capacity" >&2; exit "$LEASE_STATUS"; }
trap 'echo "pruefstand got SIGTERM" >> "$EVENTS"; exit 0' TERM
for ((n = 1; n <= $5; n++)); do
  echo "ANDROID_SERIAL=127.0.0.1:4100$n LEASE_ID=lease-$n EXPIRES_AT=2026-11-24T12:00:00Z"
done
while kill -0 "$TEST_RUNNER_PID"; do sleep 0.1; done
"""
GATE_STEPS = """\
if [ "$1" = --list-steps ]; then
  printf '%s\\n' 'android-boot mobile - selected -' 'android-e2e mobile android-boot selected -'
  exit 0
fi
case "$2" in
  android-boot) bash "$QA_SCRIPTS/android-env.sh" boot ;;
  android-e2e)
    [ -z "${OWNER_EXIT:-}" ] || touch "$OWNER_EXIT"
    sleep "$OWNER_CHECK_SECONDS"
    for pid_file in android-forward.pid android-heartbeat.pid; do
      pid="$(cut -d " " -f 1 "$QA_STATE/$pid_file" 2>/dev/null)"
      [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null ||
        echo "e2e found $pid_file alive" >> "$EVENTS"
    done
    bash "$QA_SCRIPTS/android-env.sh" stop
    ;;
  android-stop) bash "$QA_SCRIPTS/android-env.sh" stop ;;
esac
"""
GATE_SCRIPTS = Path(__file__).resolve().parents[1] / "templates/common/__strict__/scripts"
PROCESS_RUNNER = Path(__file__).resolve().parents[1] / "templates/common/scripts"
OWNER_UNTIL_FILE = """\
import os, pathlib, sys, time
runner = os.getppid()
while not pathlib.Path(sys.argv[1]).exists() and os.getppid() == runner:
    time.sleep(0.1)
"""
# Longer than the lease watchdog's 2 s poll, so a watchdog keyed to the boot step would fire.
# Runs what the scripts send through su in a PATH of the phone, everything else in the shared fake.
FAKE_PHONE_ADB = r"""
if [[ "$*" != *'shell su 0 '* ]]; then exec "$0-host" "$@"; fi
[[ ! -e "$PHONE/gone" ]] || { echo 'error: device offline' >&2; exit 1; }
export PHONE_RULES="$PHONE/rules-$2"
PATH="$PHONE/bin" exec /bin/sh -c "${*:4}"
"""
FAKE_PHONE_SU = r"""
shift
exec "$@"
"""
FAKE_PHONE_IPTABLES = r"""
[[ ! -e "$PHONE/no-nat" ]] || { echo "can't initialize iptables table nat" >&2; exit 3; }
rule="${*:5}"
case "$4" in
  -C) while read -r known; do [[ "$known" != "$rule" ]] || exit 0; done 2>/dev/null <"$PHONE_RULES"
    exit 1 ;;
  -A) echo "$rule" >>"$PHONE_RULES" ;;
esac
"""
OWNER_CHECK_SECONDS = "5"
BROKER = "https://pruefstand.lab.example"
SIGTERM_WAIT_SECONDS = 15


class BrokerTestCase(unittest.TestCase):
    def setUp(self):
        qa.AndroidQaTests.setUp(self)
        self.environment["BAUKIT_QA_DEVICE_HEARTBEAT_SECONDS"] = "2"

    executable = qa.AndroidQaTests.executable
    run_script = qa.AndroidQaTests.run_script
    prepare_start = qa.AndroidQaTests.prepare_start

    def broker_calls(self, command):
        return [
            event
            for event in self.events.read_text().splitlines()
            if event.startswith(f"pruefstand {command} ")
        ]

    def stop(self):
        return self.run_script("android-env.sh", "stop", BAUKIT_QA_DEVICE_BROKER=BROKER)


class AndroidBrokerTests(BrokerTestCase):
    def start(self, **environment):
        self.prepare_start()
        self.executable(self.tools / "pruefstand", FAKE_PRUEFSTAND)
        self.environment.pop("ANDROID_AVD_HOME")
        self.events.write_text("{}\n")
        self.attached.touch()
        return self.run_script(
            "android-env.sh",
            "start",
            BAUKIT_QA_DEVICE_BROKER=BROKER,
            BAUKIT_QA_DEVICE_BROKER_ARGS="--pool lab --label ci",
            BAUKIT_QA_ANDROID_EMULATORS="2",
            **environment,
        )

    def test_start_leases_devices_and_stop_releases_them(self):
        result = self.start()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.broker_calls("lease"),
            [
                "pruefstand lease --api 36 --count 2 --ttl 30m --wait 10m --pool lab --label ci "
                f"url={BROKER}"
            ],
        )
        self.assertEqual(
            (self.state / "android-serial").read_text(), "10.0.0.1:5555\n10.0.0.2:5555\n"
        )
        events = self.events.read_text()
        self.assertNotIn("emulator", events.replace("android-emulator", ""))
        for serial in ("10.0.0.1:5555", "10.0.0.2:5555"):
            self.assertIn(f"adb connect {serial}", events)
            self.assertIn(f"adb -s {serial} install -r", events)
        self.assertEqual(self.broker_calls("release"), [])
        stopped = self.stop()
        self.assertEqual(stopped.returncode, 0, stopped.stderr)
        self.assertEqual(
            self.broker_calls("release"), [f"pruefstand release lease-1 lease-2 url={BROKER}"]
        )
        self.assertIn("adb disconnect 10.0.0.1:5555", self.events.read_text())
        self.assertFalse((self.state / "android-leases").exists())

    def test_a_failed_start_releases_its_leases_on_exit(self):
        result = self.start(FAILURE="install")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(
            self.broker_calls("release"), [f"pruefstand release lease-1 lease-2 url={BROKER}"]
        )
        self.assertFalse((self.state / "android-leases").exists())
        self.assertFalse((self.state / "android-serial").exists())

    def test_no_capacity_exits_3_without_releasing(self):
        result = self.start(LEASE_STATUS="3")
        self.assertEqual(result.returncode, 3, result.stderr)
        self.assertIn("the device broker had no 2 free emulators within 10m", result.stderr)
        self.assertEqual(self.broker_calls("release"), [])
        self.assertNotIn("install -r", self.events.read_text())

    def fall_back(self, **environment):
        self.prepare_start()
        self.executable(self.tools / "pruefstand", FAKE_PRUEFSTAND)
        result = self.run_script(
            "android-env.sh", "start", BAUKIT_QA_DEVICE_BROKER=BROKER, **environment
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("booting local emulators instead", result.stderr)
        self.assertEqual((self.state / "android-serial").read_text().split()[0], "emulator-5556")
        self.assertIn("adb -s emulator-5556 install -r", self.events.read_text())
        self.attached.touch()
        checked = self.run_script("android-env.sh", "check", BAUKIT_QA_DEVICE_BROKER=BROKER)
        self.assertEqual(checked.returncode, 0, checked.stderr)
        stopped = self.stop()
        self.assertEqual(stopped.returncode, 0, stopped.stderr)
        self.assertIn("emu kill", self.events.read_text())
        self.assertFalse((self.state / "android-local").exists())

    def test_a_host_that_got_busy_counts_as_no_capacity(self):
        result = self.start(LEASE_STATUS="75")
        self.assertEqual(result.returncode, 3, result.stderr)
        self.assertIn(
            "the host of an offered emulator got busy before the lease"
            " (pruefstand lease ended with status 75)",
            result.stderr,
        )
        self.assertNotIn("within 10m", result.stderr)

    def test_a_host_that_got_busy_boots_local_emulators(self):
        self.fall_back(LEASE_STATUS="75")

    def test_no_capacity_boots_local_emulators_when_avds_are_installed(self):
        self.fall_back(LEASE_STATUS="3")
        self.assertEqual(self.broker_calls("release"), [])

    def test_a_leased_device_that_does_not_boot_is_released_for_a_local_emulator(self):
        self.fall_back(BAUKIT_QA_BOOT_TIMEOUT_SECONDS="0.5")
        self.assertEqual(
            self.broker_calls("release"), [f"pruefstand release lease-1 lease-2 url={BROKER}"]
        )

    def test_a_failed_release_keeps_the_stop_failing(self):
        self.assertEqual(self.start().returncode, 0)
        stopped = self.run_script(
            "android-env.sh", "stop", BAUKIT_QA_DEVICE_BROKER=BROKER, RELEASE_STATUS="1"
        )
        self.assertNotEqual(stopped.returncode, 0)
        self.assertIn("the broker reclaims them after their TTL", stopped.stderr)

    def test_reverse_accepts_a_leased_serial(self):
        result = run_process(
            ["bash", str(self.scripts / "android-env.sh"), "reverse", "10.0.0.1:5555"],
            env={**self.environment, "BAUKIT_QA_DEVICE_BROKER": BROKER},
            capture_output=True,
            text=True,
            timeout=qa.HANG_WATCHDOG_SECONDS,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("adb -s 10.0.0.1:5555 reverse tcp:18080 tcp:18080", self.events.read_text())


class AndroidHostAddressTests(BrokerTestCase):
    PHONE = "10.0.0.1:5555"

    def setUp(self):
        super().setUp()
        self.phone = self.root / "phone"
        self.environment["PHONE"] = str(self.phone)
        adb = self.sdk / "platform-tools/adb"
        adb.rename(adb.with_name("adb-host"))
        self.executable(adb, FAKE_PHONE_ADB)
        self.executable(self.phone / "bin/su", FAKE_PHONE_SU)
        self.executable(self.phone / "bin/iptables", FAKE_PHONE_IPTABLES)
        self.executable(self.phone / "bin/id", "echo 0\n")
        for program in (self.phone / "bin").iterdir():
            program.write_text(program.read_text().replace("/usr/bin/env bash", "/bin/bash", 1))
        (self.scripts / "local.sh").write_text("qa_reverse_ports=(18015)\n")

    def reverse(self, device):
        return run_process(
            ["bash", str(self.scripts / "android-env.sh"), "reverse", device],
            env={**self.environment, "BAUKIT_QA_DEVICE_BROKER": BROKER},
            capture_output=True,
            text=True,
            timeout=qa.HANG_WATCHDOG_SECONDS,
            check=False,
        )

    def rules(self, device):
        path = self.phone / f"rules-{device}"
        return path.read_text().splitlines() if path.exists() else []

    def test_a_leased_phone_sends_each_reversed_port_of_10_0_2_2_to_this_machine_once(self):
        for _ in range(2):
            result = self.reverse(self.PHONE)
            self.assertEqual(result.returncode, 0, result.stderr)
        reversed_ports = {
            event.rsplit("tcp:", 1)[1]
            for event in self.events.read_text().splitlines()
            if f"-s {self.PHONE} reverse tcp:" in event
        }
        self.assertLessEqual({"18080", "18015"}, reversed_ports)
        self.assertCountEqual(
            self.rules(self.PHONE),
            [
                f"OUTPUT -d 10.0.2.2 -p tcp --dport {port} -j REDIRECT --to-ports {port}"
                for port in reversed_ports
            ],
        )

    def test_a_local_emulator_gets_no_rule(self):
        (self.phone / "bin/su").unlink()
        result = self.reverse("emulator-5556")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.rules("emulator-5556"), [])

    def test_a_phone_image_without_root_ends_the_start_and_names_the_image_to_use(self):
        (self.phone / "bin/su").unlink()
        self.prepare_start()
        self.executable(self.tools / "pruefstand", FAKE_PRUEFSTAND)
        self.environment.pop("ANDROID_AVD_HOME")
        self.events.write_text("{}\n")
        self.attached.touch()
        result = self.run_script(
            "android-env.sh",
            "start",
            BAUKIT_QA_DEVICE_BROKER=BROKER,
            BAUKIT_QA_ANDROID_EMULATORS="1",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f"the system image of {self.PHONE} has no 'su 0'", result.stderr)
        self.assertIn("google_apis image, not google_apis_playstore", result.stderr)
        self.assertNotIn("install -r", self.events.read_text())

    def test_another_failure_of_the_rule_does_not_blame_the_image(self):
        for state, answer in (("no-nat", "iptables table nat"), ("gone", "device offline")):
            with self.subTest(state=state):
                (self.phone / state).touch()
                result = self.reverse(self.PHONE)
                (self.phone / state).unlink()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(f"could not send 10.0.2.2:18080 on {self.PHONE}", result.stderr)
                self.assertIn(answer, result.stderr)
                self.assertNotIn("google_apis", result.stderr)


PS_THAT_ANSWERS_AFTER_THE_LEASE_SCRIPT = r"""
pid="${!#}"
command_line="$(tr '\0' ' ' 2>/dev/null <"/proc/$pid/cmdline")" || true
if [[ "$*" == "-o stat= -p "* && "$command_line" == *"android-env.sh boot"* ]]; then
  while kill -0 "$pid" 2>/dev/null; do sleep 0.05; done
  echo "ps answered after the lease script" >>"$EVENTS"
fi
exec "$REAL_PS" "$@"
"""


class ForwardingBrokerTests(BrokerTestCase):
    def start(self, **environment):
        self.addCleanup(self.kill_forwarding_lease)
        self.prepare_start()
        self.executable(self.tools / "pruefstand", FAKE_FORWARDING_PRUEFSTAND)
        self.environment.pop("ANDROID_AVD_HOME")
        self.events.write_text("{}\n")
        self.attached.touch()
        return self.run_script(
            "android-env.sh",
            "start",
            BAUKIT_QA_DEVICE_BROKER=BROKER,
            BAUKIT_QA_DEVICE_PORT_FORWARD="k3d-lab",
            BAUKIT_QA_ANDROID_EMULATORS="2",
            **environment,
        )

    def kill_forwarding_lease(self):
        pid_file = self.state / "android-forward.pid"
        if pid_file.exists():
            with contextlib.suppress(ProcessLookupError):
                os.kill(int(pid_file.read_text().split()[0]), signal.SIGKILL)

    def await_sigterm(self):
        deadline = time.monotonic() + SIGTERM_WAIT_SECONDS
        while "pruefstand got SIGTERM" not in self.events.read_text():
            self.assertLess(time.monotonic(), deadline, "the lease never got SIGTERM")
            time.sleep(0.1)

    def test_start_forwards_without_heartbeat_and_stop_terminates_the_lease(self):
        result = self.start()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.broker_calls("lease"),
            ["pruefstand lease --api 36 --count 2 --ttl 30m --wait 10m --port-forward k3d-lab"],
        )
        self.assertEqual(
            (self.state / "android-serial").read_text(), "127.0.0.1:41001\n127.0.0.1:41002\n"
        )
        self.assertIn("adb connect 127.0.0.1:41001", self.events.read_text())
        self.assertFalse((self.state / "android-heartbeat.pid").exists())
        self.assertNotIn("pruefstand got SIGTERM", self.events.read_text())
        stopped = self.stop()
        self.assertEqual(stopped.returncode, 0, stopped.stderr)
        self.assertIn("pruefstand got SIGTERM", self.events.read_text())
        self.assertIn("adb disconnect 127.0.0.1:41001", self.events.read_text())
        self.assertEqual(self.broker_calls("release"), [])
        self.assertFalse((self.state / "android-forward.pid").exists())
        self.assertFalse((self.state / "android-leases").exists())

    def test_a_failed_start_releases_its_leases_on_exit(self):
        result = self.start(FAILURE="install")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("pruefstand got SIGTERM", self.events.read_text())
        self.assertFalse((self.state / "android-leases").exists())

    def test_no_capacity_exits_3_without_releasing(self):
        result = self.start(LEASE_STATUS="3")
        self.assertEqual(result.returncode, 3, result.stderr)
        self.assertIn("the device broker had no 2 free emulators within 10m", result.stderr)
        self.assertIn("BAUKIT_QA_DEVICE_PORT_FORWARD=k3d-lab", result.stderr)
        self.assertNotIn("install -r", self.events.read_text())

    def test_a_lease_that_ends_during_the_boot_ends_the_wait_for_its_device(self):
        ending = FAKE_FORWARDING_PRUEFSTAND.replace(
            'while kill -0 "$TEST_RUNNER_PID"; do sleep 0.1; done', "sleep 0.5; exit 75"
        )
        self.assertNotEqual(ending, FAKE_FORWARDING_PRUEFSTAND)
        started = time.monotonic()
        with patch(f"{__name__}.FAKE_FORWARDING_PRUEFSTAND", ending):
            result = self.start(
                FAILURE="not-booted",
                BAUKIT_QA_BOOT_TIMEOUT_SECONDS=str(qa.HANG_WATCHDOG_SECONDS),
            )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("of 127.0.0.1:41001 exited before 127.0.0.1:41001 booted", result.stderr)
        self.assertLess(time.monotonic() - started, qa.HANG_WATCHDOG_SECONDS)

    def test_a_dead_owner_terminates_the_lease(self):
        owner = start_process([sys.executable, "-c", "import time; time.sleep(1)"])
        self.addCleanup(owner.wait)
        result = self.start(BAUKIT_QA_DEVICE_OWNER_PID=str(owner.pid))
        self.assertEqual(result.returncode, 0, result.stderr)
        owner.wait()
        self.await_sigterm()

    def test_stop_after_the_lease_exited_still_succeeds(self):
        self.assertEqual(self.start().returncode, 0)
        os.kill(int((self.state / "android-forward.pid").read_text().split()[0]), signal.SIGKILL)
        stopped = self.stop()
        self.assertEqual(stopped.returncode, 0, stopped.stderr)
        self.assertIn("released or expire after their TTL", stopped.stdout)


class GateOwnedLeaseTests(BrokerTestCase):
    """Boot and e2e run as separate gate steps; the gate process owns the leases."""

    def run_gate(self, pruefstand, **environment):
        self.addCleanup(ForwardingBrokerTests.kill_forwarding_lease, self)
        self.prepare_start()
        self.executable(self.tools / "pruefstand", pruefstand)
        self.environment.pop("ANDROID_AVD_HOME")
        self.events.write_text("{}\n")
        self.attached.touch()
        steps = self.root / "steps.sh"
        steps.write_text(GATE_STEPS)
        settings = self.root / "settings.toml"
        settings.write_text("")
        return run_process(
            [
                sys.executable,
                str(GATE_SCRIPTS / "gate.py"),
                "run",
                "--script",
                f"sh {steps}",
                "--settings",
                str(settings),
                "--log-dir",
                str(self.root / "gate-logs"),
            ],
            cwd=self.root,
            env={
                **self.environment,
                "RUSTC_WRAPPER": "",
                "PYTHONPATH": str(PROCESS_RUNNER),
                "QA_SCRIPTS": str(self.scripts),
                "OWNER_CHECK_SECONDS": OWNER_CHECK_SECONDS,
                "BAUKIT_GATE_CORES": "8",
                "BAUKIT_GATE_DISK_FLOOR_GB": "0",
                "BAUKIT_GATE_CACHE": "off",
                "BAUKIT_GATE_ADMISSION": "off",
                "BAUKIT_GATE_LOCK_DIR": "",
                "BAUKIT_GATE_CORE_POOL": "",
                "BAUKIT_HEAVY_SLOT_DIR": "",
                "BAUKIT_QA_DEVICE_BROKER": BROKER,
                "BAUKIT_QA_ANDROID_EMULATORS": "2",
                **environment,
            },
            capture_output=True,
            text=True,
            timeout=qa.HANG_WATCHDOG_SECONDS,
            check=False,
        )

    def gate_output(self, result):
        logs = self.root / "gate-logs"
        return (
            result.stdout
            + result.stderr
            + "".join(path.read_text() for path in logs.rglob("*") if path.is_file())
        )

    def test_the_forwarding_lease_outlives_the_boot_step(self):
        result = self.run_gate(FAKE_FORWARDING_PRUEFSTAND, BAUKIT_QA_DEVICE_PORT_FORWARD="k3d-lab")
        self.assertEqual(result.returncode, 0, self.gate_output(result))
        events = self.events.read_text().splitlines()
        self.assertIn("e2e found android-forward.pid alive", events)
        self.assertEqual(events.count("pruefstand got SIGTERM"), 1)
        self.assertLess(
            events.index("e2e found android-forward.pid alive"),
            events.index("pruefstand got SIGTERM"),
        )
        self.assertFalse((self.state / "android-forward.pid").exists())
        self.assertFalse((self.state / "android-leases").exists())

    def test_a_script_that_ends_during_the_check_of_the_watchdog_keeps_the_lease(self):
        self.executable(self.tools / "ps", PS_THAT_ANSWERS_AFTER_THE_LEASE_SCRIPT)
        result = self.run_gate(
            FAKE_FORWARDING_PRUEFSTAND,
            BAUKIT_QA_DEVICE_PORT_FORWARD="k3d-lab",
            REAL_PS=shutil.which("ps") or "",
        )
        self.assertEqual(result.returncode, 0, self.gate_output(result))
        events = self.events.read_text().splitlines()
        self.assertIn("ps answered after the lease script", events)
        self.assertIn("e2e found android-forward.pid alive", events)

    def test_the_heartbeat_outlives_the_boot_step(self):
        result = self.run_gate(FAKE_PRUEFSTAND, BAUKIT_QA_DEVICE_HEARTBEAT_SECONDS="1")
        self.assertEqual(result.returncode, 0, self.gate_output(result))
        events = self.events.read_text().splitlines()
        self.assertIn("e2e found android-heartbeat.pid alive", events)
        self.assertGreater(len(self.broker_calls("heartbeat")), 0)
        self.assertEqual(
            self.broker_calls("release"), [f"pruefstand release lease-1 lease-2 url={BROKER}"]
        )
        self.assertFalse((self.state / "android-heartbeat.pid").exists())
        self.assertFalse((self.state / "android-leases").exists())

    def test_the_lease_ends_when_its_owner_dies(self):
        exit_file = self.root / "owner-exit"
        owner = start_process(
            [sys.executable, "-c", OWNER_UNTIL_FILE, str(exit_file)], start_new_session=True
        )
        reaper = threading.Thread(target=owner.wait, daemon=True)
        reaper.start()
        self.addCleanup(owner.kill)
        result = self.run_gate(
            FAKE_FORWARDING_PRUEFSTAND,
            BAUKIT_QA_DEVICE_PORT_FORWARD="k3d-lab",
            BAUKIT_QA_DEVICE_OWNER_PID=str(owner.pid),
            OWNER_EXIT=str(exit_file),
        )
        self.assertEqual(result.returncode, 0, self.gate_output(result))
        events = self.events.read_text()
        self.assertNotIn("e2e found android-forward.pid alive", events)
        self.assertIn("pruefstand got SIGTERM", events)


if __name__ == "__main__":
    unittest.main()
