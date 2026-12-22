import contextlib
import json
import os
import random
import signal
import sys
import time
import unittest
from pathlib import Path

import test_android_broker as broker
import test_android_qa as qa
from process_runner import start_process
from test_android_gate_emulators import BOOT_AND_E2E, GATE_SECONDS, GateTestCase

GATE_SCRIPTS = broker.GATE_SCRIPTS
OTHER_LANE = f"{BOOT_AND_E2E}\nuntil-released web - selected -"

# The product's step functions with a process in place of each emulator. Every boot looks for
# emulators of another project. A step waits for the file `until-<step>` when WAITS names it.
STEPS = r"""
set -euo pipefail
if [ "$1" = --list-steps ]; then printf '%s\n' "$STEPS"; exit 0; fi
export root="$MOBILE" state_dir="$PWD/mobile/.qa"
mkdir -p "$state_dir" "$EMULATORS"
source "$root/mobile/scripts/qa/android-broker.sh"
own="$EMULATORS/$PROJECT"
note() { printf '%s %s\n' "$PROJECT" "$*" >> "$TRACE"; }
start() {
  local other
  for other in "$EMULATORS"/*; do
    [[ -e "$other" && "$other" != "$own" ]] || continue
    ! kill -0 "$(<"$other")" 2>/dev/null || note "OVERLAPS ${other##*/}"
  done
  local loop='while kill -0 "$TEST_RUNNER_PID" && sleep 0.05; do :; done'
  setsid sh -c "$loop" emulator -avd qa </dev/null >/dev/null 2>&1 &
  printf '%s' "$!" > "$own"
  note boots
}
stop() {
  if [[ -e "$own" ]]; then
    kill -KILL "$(<"$own")" 2>/dev/null || true
    rm "$own"
    note stops
  fi
  release_emulator_host
}
write_lease() {
  [[ -z "${LEASE:-}" ]] ||
    printf 'owner_pid=%s\navd=\n' "$BAUKIT_QA_DEVICE_OWNER_PID" > "$LEASE"
}
printf '%s' "$$" > "$PWD/pid-$2"
[[ -z "${SESSIONS:-}" ]] || : > "$SESSIONS/$BAUKIT_GATE_EMULATOR_SESSION"
[[ "${STUBBORN:-}" != "$2" ]] || trap '' TERM
if [[ "${LEAVES_CHILD:-}" == "$2" ]]; then
  sh -c 'while kill -0 "$TEST_RUNNER_PID"; do sleep 0.1; done' </dev/null >/dev/null 2>&1 &
  printf '%s' "$!" > "$PWD/child"
fi
note begins "$2"
case "$2" in
  android-boot)
    acquire_emulator_host
    start
    write_lease
    ;;
  smoke) write_lease ;;
esac
if [[ " ${WAITS:-} " == *" $2 "* || "$2" == until-* ]]; then
  note waits "$2"
  until [[ -e "$PWD/until-${2#until-}" ]] || ! kill -0 "$TEST_RUNNER_PID"; do sleep 0.02; done
fi
[[ "${KILLED:-}" != "$2" ]] || kill -KILL $$
case "$2" in
  android-e2e)
    [[ -z "${E2E_STATUS:-}" ]] || exit "$E2E_STATUS"
    stop
    ;;
  android-stop)
    [[ $(grep -c "^$PROJECT begins android-stop" "$TRACE") -gt "${FAILED_STOPS:-0}" ]] || exit 5
    stop
    ;;
esac
note ends "$2"
"""


class KeeperTestCase(GateTestCase):
    def setUp(self):
        super().setUp()
        (self.root / "steps.sh").write_text(STEPS)
        self.emulators = self.root / "emulators"
        self.addCleanup(self.kill_emulators)
        self.slots = {"BAUKIT_HEAVY_SLOT_DIR": str(self.root / "slots")}

    def kill_emulators(self):
        for path in self.emulators.glob("*"):
            with contextlib.suppress(ProcessLookupError):
                os.kill(int(path.read_text()), signal.SIGKILL)

    def gate(self, project, steps=BOOT_AND_E2E, settings="", wrapper=(), **environment):
        return super().gate(
            project, steps, settings, wrapper, EMULATORS=str(self.emulators), **environment
        )

    def lease(self, resource):
        return (sys.executable, str(GATE_SCRIPTS / "gate_locks.py"), "lease", resource, "--")

    def pid(self, name):
        return int((self.root / "first" / name).read_text())

    def lines(self):
        return self.trace.read_text().splitlines()

    def events(self, project):
        kept = (f"{project} boots", f"{project} stops")
        return [line.split()[1] for line in self.lines() if line in kept]

    def assert_fails(self, process, project, message):
        self.assertEqual(process.wait(GATE_SECONDS), 1, self.output(project))
        self.assertRegex(self.output(project), message)

    def assert_second_runs_alone(self):
        self.assert_passes(self.gate("second"), "second")
        self.assertEqual([line for line in self.lines() if "OVERLAPS" in line], [])
        self.assertEqual(self.events("second"), ["boots", "stops"])

    def await_waiter(self, name="second", **environment):
        process = self.gate(name, **environment)
        self.await_text("waits for the Android emulators", lambda: self.output(name))
        return process


class DeadStepTests(KeeperTestCase):
    def assert_the_gate_stops_the_emulators(self, **environment):
        first = self.gate("first", OTHER_LANE, **environment)
        self.await_trace("first boots")
        self.assert_second_runs_alone()
        self.assertIsNone(first.poll())
        self.finish("first", "until-released")
        self.assertEqual(first.wait(GATE_SECONDS), 1, self.output("first"))
        self.assertEqual(self.events("first"), ["boots", "stops"])

    def test_a_killed_e2e_step(self):
        self.assert_the_gate_stops_the_emulators(KILLED="android-e2e")

    def test_an_e2e_step_that_fails_before_its_own_stop(self):
        self.assert_the_gate_stops_the_emulators(E2E_STATUS="1")

    def test_a_child_of_a_killed_step_ends_with_the_emulators(self):
        first = self.gate("first", KILLED="android-e2e", LEAVES_CHILD="android-e2e")
        self.assertEqual(first.wait(GATE_SECONDS), 1, self.output("first"))
        self.assertFalse(qa.process_running(self.pid("child")))

    def test_a_killed_boot_step(self):
        self.assert_the_gate_stops_the_emulators(KILLED="android-boot")

    def test_a_killed_step_on_the_booted_emulators(self):
        steps = (
            "android-boot mobile - selected -\n"
            "smoke mobile android-boot selected -\n"
            "android-e2e mobile smoke selected -\n"
            "until-released web - selected -"
        )
        first = self.gate("first", steps, '[quality]\nemulator_steps = ["smoke"]\n', KILLED="smoke")
        self.await_trace("first begins smoke")
        self.assert_second_runs_alone()
        self.finish("first", "until-released")
        self.assertEqual(first.wait(GATE_SECONDS), 1)


class FailingStopTests(KeeperTestCase):
    def test_a_stop_that_works_at_the_next_try_is_enough(self):
        self.assert_passes(self.gate("first", FAILED_STOPS="2"), "first")
        self.assert_second_runs_alone()

    def test_the_gate_kills_emulators_that_do_not_stop_and_fails(self):
        first = self.gate("first", E2E_STATUS="1", FAILED_STOPS="99")
        self.assert_fails(
            first,
            "first",
            r"emulators did not stop, so the gate killed them: emulator qa \(pid \d+",
        )
        self.assert_second_runs_alone()

    def test_a_passed_e2e_does_not_hide_a_stop_command_that_fails(self):
        first = self.gate("first", FAILED_STOPS="99")
        self.assert_fails(first, "first", "the stop command of the emulators failed")

    def test_the_lock_stays_held_while_something_is_left(self):
        pool = self.root / "pool"
        lease = pool / "slot-0.lease"
        (pool / "pool.lock").mkdir(parents=True)
        first = self.gate("first", LEASE=str(lease), BAUKIT_QA_ANDROID_POOL_DIR=str(pool))
        self.assert_fails(first, "first", rf"left: lease {lease}.*run 'make qa-android-down'")
        second = self.gate("second")
        holder = json.loads(self.host_lock.read_text())
        self.await_text(
            f"waits for the Android emulators of {self.root / 'first'} "
            f"(pid {holder['keeper']}, run 'make qa-android-down' there)",
            lambda: self.output("second"),
        )
        self.assertEqual(self.events("second"), [])
        lease.unlink()
        self.assert_passes(second, "second")

    def test_the_lock_gets_free_once_the_keeper_can_give_the_slot_back(self):
        pool = self.root / "pool"
        lease = pool / "slot-0.lease"
        (pool / "pool.lock").mkdir(parents=True)
        first = self.gate("first", LEASE=str(lease), BAUKIT_QA_ANDROID_POOL_DIR=str(pool))
        self.assert_fails(first, "first", rf"left: lease {lease}")
        self.assertTrue(lease.exists())
        (pool / "pool.lock").rmdir()
        self.assert_second_runs_alone()
        self.assertFalse(lease.exists())

    def test_a_gate_without_a_stop_command_names_what_ends_the_rest(self):
        pool = self.root / "pool"
        lease = pool / "slot-0.lease"
        (pool / "pool.lock").mkdir(parents=True)
        first = self.gate(
            "first",
            "smoke mobile - selected -",
            '[quality]\nemulator_steps = ["smoke"]\n',
            LEASE=str(lease),
            BAUKIT_QA_ANDROID_POOL_DIR=str(pool),
        )
        self.assert_fails(first, "first", rf"run 'rm {lease}'")
        lease.unlink()

    def test_the_record_of_a_session_with_containers_goes_after_the_stop(self):
        sessions = self.root / "cache/baukit/emulator-containers"
        tools = self.root / "bin"
        for directory in (sessions, tools):
            directory.mkdir(parents=True)
        (tools / "docker").write_text("#!/bin/sh\n")
        (tools / "docker").chmod(0o755)
        path = f"{tools}:{os.environ['PATH']}"
        self.assert_passes(self.gate("first", SESSIONS=str(sessions), PATH=path), "first")
        self.assertEqual(list(sessions.iterdir()), [])


class DeadGateTests(KeeperTestCase):
    def assert_the_waiter_boots_only_after_the_stop(self, first, waiter):
        self.await_trace("first begins android-stop")
        for path in (self.root / "first").glob("pid-*"):
            running = qa.process_running(int(path.read_text()))
            self.assertEqual(running, path.name == "pid-android-stop", path.name)
        self.assertEqual(self.events("second"), [])
        self.finish("first", "until-android-stop")
        self.assert_passes(waiter, "second")
        self.assertNotEqual(first.wait(GATE_SECONDS), 0)
        lines = self.lines()
        self.assertLess(lines.index("first stops"), lines.index("second boots"))
        self.assertEqual([line for line in lines if "OVERLAPS" in line], [])
        self.assertNotIn("first ends android-e2e", lines)

    def first_with_waiter(self, step="android-e2e"):
        first = self.gate("first", WAITS=f"{step} android-stop")
        self.await_trace(f"first begins {step}")
        self.await_trace("first boots")
        return first, self.await_waiter()

    def test_a_gate_killed_during_e2e(self):
        first, waiter = self.first_with_waiter()
        first.kill()
        self.assert_the_waiter_boots_only_after_the_stop(first, waiter)

    def test_a_gate_killed_during_boot(self):
        first, waiter = self.first_with_waiter("android-boot")
        first.kill()
        self.assert_the_waiter_boots_only_after_the_stop(first, waiter)

    def test_a_kill_of_the_whole_group_of_the_gate(self):
        first = self.gate("first", WAITS="android-e2e android-stop", wrapper=("setsid",))
        self.await_trace("first begins android-e2e")
        waiter = self.await_waiter()
        os.killpg(first.pid, signal.SIGKILL)
        self.assert_the_waiter_boots_only_after_the_stop(first, waiter)

    def test_a_signal_ends_a_gate_that_started_with_ctrl_c_ignored(self):
        ignoring = ("sh", "-c", 'trap "" INT; exec "$@"', "sh")
        first = self.gate("first", "until-released web - selected -", wrapper=ignoring)
        self.await_trace("first waits until-released")
        first.send_signal(signal.SIGINT)
        self.assertNotEqual(first.wait(GATE_SECONDS), 0)
        self.assertIn("gate: interrupted; stopping running steps", self.output("first"))
        self.assertFalse(qa.process_running(self.pid("pid-until-released")))

    def test_a_second_signal_at_any_moment_ends_every_step(self):
        first = self.gate(
            "first",
            OTHER_LANE,
            WAITS="android-e2e",
            STUBBORN="until-released",
            BAUKIT_GATE_INTERRUPT_GRACE_SECONDS=str(10 * GATE_SECONDS),
        )
        for step in ("android-e2e", "until-released"):
            self.await_trace(f"first waits {step}")
        signals = random.SystemRandom().sample((signal.SIGINT, signal.SIGTERM), 2)
        delay = random.SystemRandom().uniform(0, 0.05)
        first.send_signal(signals[0])
        time.sleep(delay)
        first.send_signal(signals[1])
        self.assertNotEqual(first.wait(GATE_SECONDS), 0, (signals, delay))
        for step in ("android-e2e", "until-released"):
            self.assertFalse(qa.process_running(self.pid(f"pid-{step}")), (step, signals, delay))
        self.assertIn("ended by a second signal", self.output("first"))
        self.assert_second_runs_alone()

    def assert_a_second_signal_leaves_the_stop_running(self, signum):
        first, waiter = self.first_with_waiter()
        first.send_signal(signum)
        self.await_trace("first begins android-stop")
        self.assertIsNone(first.poll())
        first.send_signal(signum)
        self.assertNotEqual(first.wait(GATE_SECONDS), 0)
        self.assert_the_waiter_boots_only_after_the_stop(first, waiter)

    def test_a_second_ctrl_c_during_the_stop(self):
        self.assert_a_second_signal_leaves_the_stop_running(signal.SIGINT)

    def test_a_second_sigterm_during_the_stop(self):
        self.assert_a_second_signal_leaves_the_stop_running(signal.SIGTERM)

    def test_two_signals_right_after_each_other(self):
        first, waiter = self.first_with_waiter()
        first.send_signal(signal.SIGINT)
        first.send_signal(signal.SIGTERM)
        self.assert_the_waiter_boots_only_after_the_stop(first, waiter)

    def test_a_signal_during_boot(self):
        first, waiter = self.first_with_waiter("android-boot")
        first.send_signal(signal.SIGTERM)
        self.assert_the_waiter_boots_only_after_the_stop(first, waiter)

    def test_no_process_of_a_killed_gate_stays(self):
        first, waiter = self.first_with_waiter()
        keeper = json.loads(self.host_lock.read_text())["keeper"]
        first.kill()
        self.assert_the_waiter_boots_only_after_the_stop(first, waiter)
        self.assertFalse(Path("/proc", keeper).exists())


class SlotOrderTests(KeeperTestCase):
    ONE_EACH = "docker-heavy=1 emulator-browser=1"

    def test_a_step_that_joins_the_emulators_never_waits_for_a_slot(self):
        shared = {**self.slots, "BAUKIT_GATE_RESOURCE_CAPACITY": self.ONE_EACH}
        first = self.gate(
            "first",
            "android-boot mobile - selected -\n"
            "before-smoke device android-boot selected -\n"
            "smoke device before-smoke selected -\n"
            "android-e2e mobile android-boot selected -",
            '[quality]\nemulator_steps = ["smoke"]\n'
            '[quality.resources]\ndocker-heavy = ["smoke"]\n',
            WAITS="before-smoke android-e2e",
            **shared,
        )
        self.await_trace("first begins before-smoke")
        second = self.gate(
            "second",
            "heavy web - selected -",
            '[quality.resources]\ndocker-heavy = ["heavy"]\nemulator-browser = ["heavy"]\n',
            **shared,
        )
        self.await_text("Waiting for a free docker-heavy", lambda: self.output("second"))
        self.finish("first", "until-before-smoke")
        self.await_trace("first ends smoke")
        self.finish("first", "until-android-e2e")
        self.assert_passes(first, "first")
        self.assert_passes(second, "second")

    def test_two_runs_that_wait_for_each_other_end_with_the_holders_named(self):
        shared = {
            **self.slots,
            "BAUKIT_GATE_RESOURCE_CAPACITY": self.ONE_EACH,
            "BAUKIT_GATE_SLOT_WAIT_SECONDS": "1",
        }
        blocked = {
            name: self.gate(
                name,
                "until-ready web - selected -\nheavy web until-ready selected -",
                f'[quality.resources]\n{needs} = ["heavy"]\n',
                wrapper=self.lease(holds),
                **shared,
            )
            for name, holds, needs in (
                ("first", "docker-heavy", "emulator-browser"),
                ("second", "emulator-browser", "docker-heavy"),
            )
        }
        for name in blocked:
            self.await_trace(f"{name} begins until-ready")
        for name in blocked:
            self.finish(name, "until-ready")
        codes = {name: process.wait(GATE_SECONDS) for name, process in blocked.items()}
        self.assertIn(1, codes.values())
        failed = next(name for name, code in codes.items() if code)
        self.assertRegex(
            self.output(failed), r"heavy failed: no free \S+ slot, held by \S+ \(pid \d+\)"
        )

    def test_a_step_apart_from_the_emulators_never_borrows_their_slot(self):
        gate = self.gate(
            "first",
            "android-boot mobile - selected -\n"
            "until-ready mobile android-boot selected -\n"
            "android-e2e mobile until-ready selected -\n"
            "apart web android-boot selected -",
            '[quality.resources]\nemulator-browser = ["apart"]\n',
            BAUKIT_GATE_RESOURCE_CAPACITY=self.ONE_EACH,
            **self.slots,
        )
        self.await_text("Waiting for a free emulator-browser", lambda: self.output("first"))
        self.finish("first", "until-ready")
        self.assert_passes(gate, "first")
        lines = self.lines()
        self.assertLess(lines.index("first stops"), lines.index("first begins apart"))

    def test_a_step_on_the_emulators_leaves_the_other_slot_free(self):
        gate = self.gate("first", WAITS="android-e2e", **self.slots)
        self.await_trace("first begins android-e2e")
        browser = start_process(
            [*self.lease("emulator-browser"), "true"],
            env={
                "PATH": "/usr/bin:/bin",
                "PYTHONPATH": str(broker.PROCESS_RUNNER),
                "BAUKIT_GATE_SLOT_WAIT_SECONDS": "0",
                "BAUKIT_GATE_RESOURCE_CAPACITY": "emulator-browser=2",
                **self.slots,
            },
        )
        self.addCleanup(browser.wait)
        self.addCleanup(browser.kill)
        self.assertEqual(browser.wait(qa.HANG_WATCHDOG_SECONDS), 0)
        self.finish("first", "until-android-e2e")
        self.assert_passes(gate, "first")

    def test_a_terminated_gate_stops_waiting_for_the_emulators(self):
        holder = self.gate("first", WAITS="android-e2e")
        self.await_trace("first begins android-e2e")
        waiter = self.await_waiter()
        waiter.send_signal(signal.SIGTERM)
        self.assertNotEqual(waiter.wait(GATE_SECONDS), 0)
        steps = json.loads((self.root / "second/logs/timings.json").read_text())["steps"]
        self.assertIn(("android-boot", "interrupted"), [(s["name"], s["status"]) for s in steps])
        self.assertIsNone(holder.poll())
        self.finish("first", "until-android-e2e")
        self.assert_passes(holder, "first")

    def test_a_terminated_gate_stops_waiting_for_a_slot(self):
        shared = {**self.slots, "BAUKIT_GATE_RESOURCE_CAPACITY": self.ONE_EACH}
        settings = '[quality.resources]\ndocker-heavy = ["until-released"]\n'
        steps = "until-released web - selected -"
        holder = self.gate("holder", steps, settings, **shared)
        self.await_trace("holder begins until-released")
        waiter = self.gate("waiter", steps, settings, **shared)
        self.await_text("Waiting for a free docker-heavy", lambda: self.output("waiter"))
        waiter.send_signal(signal.SIGTERM)
        self.assertNotEqual(waiter.wait(GATE_SECONDS), 0)
        self.assertIsNone(holder.poll())
        self.finish("holder", "until-released")
        self.assert_passes(holder, "holder")


if __name__ == "__main__":
    unittest.main()
