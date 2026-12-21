import re
import sys
import time
import unittest

import test_android_broker as broker
import test_android_qa as qa
from process_runner import start_process
from test_android_gate_emulators import BOOT_AND_E2E, HOST_LOCK, GateTestCase

EMULATOR_BROWSER = "emulator-browser"
DOCKER_HEAVY = "docker-heavy"
WAITING = re.compile("Waiting for a free|waits for the Android emulators")

# Holds the host lock like a session outside a gate, for another project until the file appears.
SESSION = """
import importlib.util, os, pathlib, sys, time
spec = importlib.util.spec_from_file_location("host_lock", sys.argv[1])
host_lock = importlib.util.module_from_spec(spec)
sys.modules["host_lock"] = host_lock
spec.loader.exec_module(host_lock)
path, own, switch = map(pathlib.Path, sys.argv[2:5])
holder = {"pid": str(os.getpid()), "started": host_lock.start_of(os.getpid())}
with host_lock.open_lock(path) as lock:
    assert host_lock.try_lock(lock)
    host_lock.write_holder(lock, {**holder, "state_dir": "/another/project"})
    print("holds", flush=True)
    while not switch.exists():
        time.sleep(0.02)
    host_lock.write_holder(lock, {**holder, "state_dir": str(own)})
    print("switched", flush=True)
    time.sleep(600)
"""


def after_boot(step, resource=""):
    steps = (
        "android-boot mobile - selected -\n"
        f"{step} web android-boot selected -\n"
        f"android-e2e mobile {step} selected -"
    )
    return steps, f'[quality.resources]\n{resource} = ["{step}"]\n' if resource else ""


class SpanTestCase(GateTestCase):
    def setUp(self):
        super().setUp()
        self.slots = {"BAUKIT_HEAVY_SLOT_DIR": str(self.root / "slots")}
        self.locks_script = str(broker.GATE_SCRIPTS / "gate_locks.py")

    def lease(self, resource):
        return (sys.executable, self.locks_script, "lease", resource, "--")

    def await_output(self, project, text):
        self.await_text(text, lambda: self.output(project))

    def session(self, project, *, own):
        switch = self.root / "switch"
        if own:
            switch.touch()
        log = self.root / "session.log"
        with log.open("w") as output:
            process = start_process(
                [
                    sys.executable,
                    "-c",
                    SESSION,
                    str(HOST_LOCK),
                    str(self.host_lock),
                    str(self.root / project / "mobile/.qa"),
                    str(switch),
                ],
                stdout=output,
                stderr=output,
            )
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        self.await_text("switched" if own else "holds", log.read_text)
        return switch


class SlotTests(SpanTestCase):
    def run_holder_beside_wrappers(self, resource, **environment):
        steps, settings = after_boot("until-released", resource)
        shared = {**self.slots, **environment}
        holder = self.gate("holder", steps, settings, **shared)
        self.await_trace("holder boots")
        wrapped = {
            name: self.gate(name, wrapper=self.lease(resource), **shared)
            for name in ("second", "third")
        }
        for name in wrapped:
            self.await_text("True", lambda name=name: str(bool(WAITING.search(self.output(name)))))
        self.finish("holder", "until-released")
        self.assert_passes(holder, "holder")
        for name, process in wrapped.items():
            self.assert_passes(process, name)

    def test_the_holder_finishes_beside_wrappers_that_hold_every_other_browser_slot(self):
        self.run_holder_beside_wrappers(EMULATOR_BROWSER)

    def test_the_holder_finishes_beside_wrappers_around_docker_slots(self):
        self.run_holder_beside_wrappers(DOCKER_HEAVY)

    def test_a_gate_without_a_slot_leaves_the_emulators_to_a_wrapped_gate(self):
        steps, _ = after_boot("until-released")
        wrapped = {}
        for name in ("first", "second"):
            wrapped[name] = self.gate(
                name, steps, wrapper=self.lease(EMULATOR_BROWSER), **self.slots
            )
            self.await_output(name, "android-boot " + ("started" if name == "first" else "waits"))
        bare = self.gate("bare", **self.slots)
        self.await_output("bare", "waits for a free slot of emulator-browser")
        for name, process in wrapped.items():
            self.finish(name, "until-released")
            self.assert_passes(process, name)
        self.assert_passes(bare, "bare")

    def test_a_gate_that_waits_for_the_emulators_leaves_the_slot_to_a_browser_run(self):
        steps, _ = after_boot("until-released")
        holder = self.gate("holder", steps, **self.slots)
        self.await_trace("holder boots")
        waiting = self.gate("waiting", **self.slots)
        self.await_output("waiting", "waits for the Android emulators")
        browser = start_process(
            [*self.lease(EMULATOR_BROWSER), "true"],
            env={"PATH": "/usr/bin:/bin", "PYTHONPATH": str(broker.PROCESS_RUNNER), **self.slots},
        )
        self.addCleanup(browser.wait)
        self.addCleanup(browser.kill)
        self.assertEqual(browser.wait(qa.HANG_WATCHDOG_SECONDS), 0)
        self.assertIsNone(waiting.poll())
        self.finish("holder", "until-released")
        self.assert_passes(holder, "holder")
        self.assert_passes(waiting, "waiting")


class OwnSessionTests(SpanTestCase):
    E2E = "android-e2e mobile - selected -"

    def test_e2e_alone_uses_the_emulators_that_its_project_already_runs(self):
        self.session("first", own=True)
        self.assert_passes(self.gate("first", self.E2E), "first")
        self.assertIn("uses the emulators that this project started", self.output("first"))

    def test_e2e_alone_reports_unusable_emulators_at_once(self):
        self.session("first", own=True)
        gate = self.gate("first", self.E2E, E2E_STATUS="7")
        self.assertEqual(gate.wait(qa.HANG_WATCHDOG_SECONDS), 1)
        self.assertIn("android-e2e failed with exit 7", self.output("first"))

    def test_e2e_uses_own_emulators_that_appear_while_it_waits(self):
        switch = self.session("first", own=False)
        gate = self.gate("first", self.E2E)
        self.await_output("first", "waits for the Android emulators of /another/project")
        switch.touch()
        self.assert_passes(gate, "first")

    def test_boot_replaces_own_emulators_that_appear_while_it_waits(self):
        switch = self.session("first", own=False)
        gate = self.gate("first")
        self.await_output("first", "waits for the Android emulators of /another/project")
        switch.touch()
        self.assert_passes(gate, "first")
        self.assertIn("found emulators of this project; running android-stop", self.output("first"))

    def test_a_step_before_boot_uses_own_emulators_and_boot_replaces_them_later(self):
        self.session("first", own=True)
        steps = (
            "until-smoke mobile - selected -\n"
            "android-boot mobile until-smoke selected -\n"
            "android-e2e mobile android-boot selected -"
        )
        gate = self.gate("first", steps, '[quality]\nemulator_steps = ["until-smoke"]\n')
        self.await_trace("first runs until-smoke")
        self.finish("first", "until-smoke")
        self.assert_passes(gate, "first")
        self.assertIn("found emulators of this project; running android-stop", self.output("first"))


class UnusedSpanTests(SpanTestCase):
    def assert_others_get_the_emulators(self, steps):
        first = self.gate("first", f"{steps}\nuntil-released web - selected -")
        self.await_trace("first boots")
        self.assert_passes(self.gate("second"), "second")
        self.assertIsNone(first.poll())
        self.finish("first", "until-released")
        first.wait(qa.HANG_WATCHDOG_SECONDS)
        stops = [
            line for line in self.trace.read_text().splitlines() if line == "first stops emulators"
        ]
        self.assertEqual(len(stops), 1)

    def test_a_failed_step_before_e2e_frees_the_emulators_at_once(self):
        self.assert_others_get_the_emulators(
            "android-boot mobile - selected -\n"
            "fails mobile android-boot selected -\n"
            "android-e2e mobile fails selected -"
        )

    def test_a_boot_without_e2e_frees_the_emulators_at_once(self):
        self.assert_others_get_the_emulators("android-boot mobile - selected -")

    def test_emulators_stay_for_a_later_step_of_a_gate_without_e2e(self):
        steps = (
            "android-boot mobile - selected -\n"
            "until-released web - selected -\n"
            "smoke mobile android-boot,until-released selected -"
        )
        gate = self.gate("first", steps, '[quality]\nemulator_steps = ["smoke"]\n')
        self.await_output("first", "android-boot passed")
        time.sleep(0.5)
        self.finish("first", "until-released")
        self.assert_passes(gate, "first")
        self.assertEqual(
            [line for line in self.trace.read_text().splitlines() if "until" not in line],
            [
                "first boots emulators",
                "first runs smoke",
                "first ended smoke",
                "first stops emulators",
            ],
        )


class CoreReserveTests(SpanTestCase):
    def test_a_gate_that_waits_for_the_emulators_uses_its_cores_for_other_steps(self):
        self.session("other", own=False)
        steps = (
            f"{BOOT_AND_E2E}\nuntil-released web - selected -\nlate web until-released selected -"
        )
        gate = self.gate("first", steps, BAUKIT_GATE_CORES="6")
        self.await_output("first", "waits for the Android emulators")
        self.finish("first", "until-released")
        self.await_output("first", "late started")
        granted = re.search(r"late started with (\d+) cores", self.output("first"))
        self.assertEqual(int(granted[1]), 3, self.output("first"))
        self.assertIsNone(gate.poll())


if __name__ == "__main__":
    unittest.main()
