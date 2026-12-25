import os
import signal
import sys
import tempfile
import time
import unittest
from pathlib import Path

import test_android_broker as broker
import test_android_qa as qa
from process_runner import end_now, run_process, start_process
from test_gate_template import TEMPLATES

MOBILE = TEMPLATES.parent / "mobile"
HOST_LOCK = MOBILE / "mobile/scripts/qa/android-host-lock.py"
GATE_SECONDS = 60
STARTUP_SECONDS = 20

# The product's step functions, with the real broker script but without an emulator.
STEPS = r"""
set -euo pipefail
if [ "$1" = --list-steps ]; then printf '%s\n' "$STEPS"; exit 0; fi
export root="$MOBILE" state_dir="$PWD/mobile/.qa"
mkdir -p "$state_dir"
source "$root/mobile/scripts/qa/android-broker.sh"
note() { printf '%s %s %s\n' "$PROJECT" "$1" "$2" >> "$TRACE"; }
nap() { timeout --foreground "$1" tail --pid="$TEST_RUNNER_PID" -s 0.05 -f /dev/null || true; }
stop_emulators() {
  if [[ -e "$state_dir/up" ]]; then
    rm "$state_dir/up"
    note stops emulators
  fi
  release_emulator_host
}
case "$2" in
  android-boot)
    acquire_emulator_host
    touch "$state_dir/up"
    note boots emulators
    [[ -z "${BOOT_STATUS:-}" ]] || exit "$BOOT_STATUS"
    ;;
  android-e2e)
    [[ -z "${E2E_STATUS:-}" ]] || exit "$E2E_STATUS"
    note uses emulators
    nap "${E2E_SECONDS:-0.3}"
    stop_emulators
    ;;
  android-stop) stop_emulators ;;
  between) nap "${BETWEEN_SECONDS:-0.01}" ;;
  until-*)
    note runs "$2"
    until [[ -e "$PWD/$2" ]] || ! kill -0 "$TEST_RUNNER_PID"; do sleep 0.05; done
    note ended "$2"
    ;;
  fails) exit 4 ;;
  *) note runs "$2"; sleep 0.3; note ended "$2" ;;
esac
"""
BOOT_AND_E2E = "android-boot mobile - selected -\nandroid-e2e mobile android-boot selected -"
SLOW_BUILD = (
    "android-boot mobile - selected -\n"
    "between mobile android-boot selected -\n"
    "android-e2e mobile between selected -"
)


class GateTestCase(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.trace = self.root / "trace"
        self.host_lock = self.root / "cache/baukit/android-emulators.lock"
        (self.root / "steps.sh").write_text(STEPS)

    def gate(self, project, steps=BOOT_AND_E2E, settings="", wrapper=(), **environment):
        directory = self.root / project
        directory.mkdir(exist_ok=True)
        (directory / "settings.toml").write_text(settings)
        inherited = {
            name: value for name, value in os.environ.items() if not name.startswith("BAUKIT_")
        }
        with (directory / "gate.log").open("a") as log:
            process = start_process(
                [
                    *wrapper,
                    sys.executable,
                    str(broker.GATE_SCRIPTS / "gate.py"),
                    "run",
                    "--script",
                    f"bash {self.root / 'steps.sh'}",
                    "--settings",
                    "settings.toml",
                    "--log-dir",
                    str(directory / "logs"),
                ],
                cwd=directory,
                stdout=log,
                stderr=log,
                env={
                    **inherited,
                    "RUSTC_WRAPPER": "",
                    "PYTHONPATH": str(broker.PROCESS_RUNNER),
                    "XDG_CACHE_HOME": str(self.root / "cache"),
                    "MOBILE": str(MOBILE),
                    "PROJECT": project,
                    "STEPS": steps,
                    "TRACE": str(self.trace),
                    "TEST_RUNNER_PID": str(os.getpid()),
                    "BAUKIT_GATE_CORES": "8",
                    "BAUKIT_GATE_DISK_FLOOR_GB": "0",
                    "BAUKIT_GATE_CACHE": "off",
                    "BAUKIT_GATE_ADMISSION": "off",
                    "BAUKIT_GATE_INTERRUPT_GRACE_SECONDS": "2",
                    **environment,
                },
            )
        self.addCleanup(self.stop, process)
        return process

    def stop(self, process):
        """A gate that is killed leaves steps behind, which write into the folder of the test."""
        process.terminate()
        try:
            process.wait(GATE_SECONDS)
        finally:
            end_now(process)

    def finish(self, project, step):
        (self.root / project / step).touch()

    def output(self, project):
        return (self.root / project / "gate.log").read_text()

    def assert_passes(self, process, project):
        try:
            status = process.wait(GATE_SECONDS)
        except Exception:
            self.fail(f"the gate of {project} hangs: {self.output(project)}")
        self.assertEqual(status, 0, self.output(project))

    def await_text(self, text, read):
        deadline = time.monotonic() + STARTUP_SECONDS
        while text not in (seen := read()):
            self.assertLess(time.monotonic(), deadline, f"{text!r} not in {seen!r}")
            time.sleep(0.05)

    def await_trace(self, text):
        self.await_text(text, lambda: self.trace.read_text() if self.trace.exists() else "")

    def assert_one_project_at_a_time(self, projects):
        lines = self.trace.read_text().splitlines()
        self.assertEqual(len(lines), 3 * projects, lines)
        for start in range(0, len(lines), 3):
            block = [line.split() for line in lines[start : start + 3]]
            self.assertEqual([line[1] for line in block], ["boots", "uses", "stops"], lines)
            self.assertEqual(len({line[0] for line in block}), 1, lines)


class ConcurrentGateTests(GateTestCase):
    def run_while_the_first_builds(self, waiting, **shared):
        first = self.gate("first", SLOW_BUILD, BETWEEN_SECONDS="2", **shared)
        self.await_trace("first boots")
        others = {name: self.gate(name, **shared) for name in waiting}
        self.assert_passes(first, "first")
        for name, process in others.items():
            self.assert_passes(process, name)
        self.assert_one_project_at_a_time(1 + len(waiting))

    def test_a_second_gate_never_holds_the_android_lock_against_the_first(self):
        self.run_while_the_first_builds(["second"], BAUKIT_GATE_LOCK_DIR=str(self.root / "locks"))
        self.assertIn(
            f"android-boot waits for the Android emulators of {self.root / 'first'}",
            self.output("second"),
        )

    def test_three_waiting_gates_all_finish(self):
        self.run_while_the_first_builds(
            ["second", "third", "fourth"],
            BAUKIT_GATE_LOCK_DIR=str(self.root / "locks"),
            BAUKIT_HEAVY_SLOT_DIR=str(self.root / "slots"),
            BAUKIT_GATE_CORE_POOL=str(self.root / "pool"),
        )

    def test_waiting_gates_hold_no_emulator_browser_slot(self):
        self.run_while_the_first_builds(
            ["second", "third"], BAUKIT_HEAVY_SLOT_DIR=str(self.root / "slots")
        )

    def test_a_waiting_gate_runs_its_other_android_steps_only_after_the_first(self):
        settings = '[quality.resources]\nandroid = ["android-extra"]\n'
        shared = {"BAUKIT_GATE_LOCK_DIR": str(self.root / "locks")}
        first = self.gate("first", SLOW_BUILD, BETWEEN_SECONDS="2", **shared)
        self.await_trace("first boots")
        second = self.gate("second", "android-extra mobile - selected -", settings, **shared)
        self.assert_passes(first, "first")
        self.assert_passes(second, "second")
        lines = self.trace.read_text().splitlines()
        self.assertEqual(
            lines[2:],
            [
                "first stops emulators",
                "second runs android-extra",
                "second ended android-extra",
            ],
        )

    def test_a_configured_wait_limit_fails_the_step_and_names_the_holder(self):
        first = self.gate("first", SLOW_BUILD, BETWEEN_SECONDS="4")
        self.await_trace("first boots")
        second = self.gate("second", BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS="1")
        self.assertEqual(second.wait(GATE_SECONDS), 1)
        self.assertIn(
            f"{self.host_lock} after 1 s; run 'make qa-android-down' there", self.output("second")
        )
        self.assert_passes(first, "first")

    def test_a_terminated_waiter_ends_and_a_terminated_holder_frees_the_lock(self):
        first = self.gate("first", SLOW_BUILD, BETWEEN_SECONDS="60")
        self.await_trace("first boots")
        waiter = self.gate("waiter")
        self.await_text("waits for the Android emulators", lambda: self.output("waiter"))
        third = self.gate("third")
        waiter.send_signal(signal.SIGTERM)
        self.assertNotEqual(waiter.wait(GATE_SECONDS), 0)
        first.send_signal(signal.SIGTERM)
        self.assertNotEqual(first.wait(GATE_SECONDS), 0)
        self.assert_passes(third, "third")
        self.assert_one_project_at_a_time_after_stop()

    def assert_one_project_at_a_time_after_stop(self):
        lines = self.trace.read_text().splitlines()
        self.assertEqual(
            lines,
            [
                "first boots emulators",
                "first stops emulators",
                "third boots emulators",
                "third uses emulators",
                "third stops emulators",
            ],
        )

    def test_a_failed_boot_frees_the_lock_while_its_gate_still_runs(self):
        steps = "android-boot mobile - selected -\nbetween web - selected -"
        first = self.gate("first", steps, BOOT_STATUS="3", BETWEEN_SECONDS="30")
        self.await_text("android-boot failed", lambda: self.output("first"))
        self.assert_passes(self.gate("second"), "second")
        self.assertIsNone(first.poll())


class OneGateTests(GateTestCase):
    def test_another_emulator_step_waits_for_the_end_of_the_e2e_step(self):
        steps = f"{SLOW_BUILD}\nconformance device - selected -"
        settings = '[quality]\nemulator_steps = ["conformance"]\n'
        gate = self.gate("first", steps, settings, BETWEEN_SECONDS="1")
        self.assert_passes(gate, "first")
        lines = self.trace.read_text().splitlines()
        apart = {"first runs conformance", "first ended conformance"}
        position = lines.index("first runs conformance")
        self.assertEqual(lines[position + 1], "first ended conformance")
        self.assertEqual(
            [line for line in lines if line not in apart],
            ["first boots emulators", "first uses emulators", "first stops emulators"],
        )
        self.assertIn(position, (0, 3))

    def test_a_step_between_boot_and_e2e_runs_on_the_booted_emulators(self):
        steps = (
            "android-boot mobile - selected -\n"
            "smoke mobile android-boot selected -\n"
            "android-e2e mobile smoke selected -"
        )
        settings = '[quality]\nemulator_steps = ["smoke"]\n'
        self.assert_passes(self.gate("first", steps, settings), "first")
        self.assertEqual(
            self.trace.read_text().splitlines()[0:2],
            [
                "first boots emulators",
                "first runs smoke",
            ],
        )

    def test_a_boot_without_e2e_is_stopped_before_the_next_emulator_step(self):
        steps = "android-boot mobile - selected -\nconformance device between selected -"
        steps = f"{steps}\nbetween web - selected -"
        settings = '[quality]\nemulator_steps = ["conformance"]\n'
        self.assert_passes(self.gate("first", steps, settings, BETWEEN_SECONDS="2"), "first")
        self.assertEqual(
            self.trace.read_text().splitlines(),
            [
                "first boots emulators",
                "first stops emulators",
                "first runs conformance",
                "first ended conformance",
            ],
        )

    def test_the_gate_replaces_the_session_of_its_own_project(self):
        state_dir = self.root / "first/mobile/.qa"
        owner = qa.start_sleeper(self)
        run_process(
            [
                sys.executable,
                str(HOST_LOCK),
                "acquire",
                str(self.host_lock),
                str(owner.pid),
                str(state_dir),
                "0",
            ],
            check=True,
        )
        self.assert_passes(self.gate("first"), "first")
        self.assertIn("found emulators of this project; running android-stop", self.output("first"))


class BrokerFallbackTests(broker.BrokerTestCase):
    """The gate's order when only a failed lease shows that a step needs local emulators."""

    def run_gate(self, **environment):
        self.prepare_start()
        self.executable(self.tools / "pruefstand", broker.FAKE_PRUEFSTAND)
        self.events.write_text("{}\n")
        (self.root / "steps.sh").write_text(broker.GATE_STEPS)
        (self.root / "settings.toml").write_text("")
        with (self.root / "gate.log").open("w") as log:
            process = start_process(
                [
                    sys.executable,
                    str(broker.GATE_SCRIPTS / "gate.py"),
                    "run",
                    "--script",
                    f"sh {self.root / 'steps.sh'}",
                    "--settings",
                    str(self.root / "settings.toml"),
                    "--log-dir",
                    str(self.root / "gate-logs"),
                ],
                cwd=self.root,
                stdout=log,
                stderr=log,
                env={
                    **self.environment,
                    "RUSTC_WRAPPER": "",
                    "PYTHONPATH": str(broker.PROCESS_RUNNER),
                    "QA_SCRIPTS": str(self.scripts),
                    "OWNER_CHECK_SECONDS": "0",
                    "BAUKIT_GATE_CORES": "8",
                    "BAUKIT_GATE_DISK_FLOOR_GB": "0",
                    "BAUKIT_GATE_CACHE": "off",
                    "BAUKIT_GATE_ADMISSION": "off",
                    "BAUKIT_GATE_LOCK_DIR": str(self.root / "gate-locks"),
                    "BAUKIT_QA_DEVICE_BROKER": broker.BROKER,
                    "LEASE_STATUS": "3",
                    **environment,
                },
            )
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        return process

    def log(self):
        logs = [self.root / "gate.log", *(self.root / "gate-logs").glob("*.log")]
        return "".join(path.read_text() for path in logs)

    def android_lock_is_free(self):
        probe = "import fcntl,sys; fcntl.flock(open(sys.argv[1], 'a'), fcntl.LOCK_EX | 4)"
        lock = str(self.root / "gate-locks/android.lock")
        return (
            run_process(
                [sys.executable, "-c", probe, lock], capture_output=True, check=False
            ).returncode
            == 0
        )

    def test_a_failed_lease_waits_for_the_host_lock_without_the_android_lock(self):
        owner = qa.start_sleeper(self)
        host_lock = Path(self.environment["XDG_CACHE_HOME"], "baukit/android-emulators.lock")
        run_process(
            [
                sys.executable,
                str(HOST_LOCK),
                "acquire",
                str(host_lock),
                str(owner.pid),
                "/another/project",
                "0",
            ],
            check=True,
        )
        gate = self.run_gate()
        deadline = time.monotonic() + qa.HANG_WATCHDOG_SECONDS
        while "waits for the Android emulators of /another/project" not in self.log():
            self.assertLess(time.monotonic(), deadline, self.log())
            self.assertIsNone(gate.poll(), self.log())
            time.sleep(0.05)
        self.assertTrue(self.android_lock_is_free())
        owner.kill()
        self.assertEqual(gate.wait(qa.HANG_WATCHDOG_SECONDS), 0, self.log())
        self.assertIn("android-boot runs again on local emulators", self.log())
        self.assertEqual(len(self.broker_calls("lease")), 1)


if __name__ == "__main__":
    unittest.main()
