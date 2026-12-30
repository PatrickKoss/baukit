import contextlib
import importlib.util
import itertools
import sys
import tempfile
import threading
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent


def load(name):
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


host = load("gate_host")
admission = load("gate_admission")

CORES = 4
GIB_KIB = 1024 * 1024
THREAD_SECONDS = 30


class FakeTime:
    """One clock for monotonic and wall time; sleeping advances it and runs scheduled loads."""

    def __init__(self, proc):
        self.now = 1_000.0
        self.proc = proc
        self.sleeps = []
        self.schedule = []

    def __call__(self):
        return self.now

    def sleep(self, seconds):
        self.sleeps.append(seconds)
        self.now += seconds
        while self.schedule and self.schedule[0][0] <= self.now:
            _, load1 = self.schedule.pop(0)
            self.proc.load(load1)


class Turns:
    """Threads that share one FakeTime: the one whose sleep ends first runs, the others wait."""

    def __init__(self, time, threads):
        self.time = time
        self.due = {index: time.now for index in range(threads)}
        self.changed = threading.Condition()

    def wait_turn(self, index):
        self.changed.wait_for(lambda: min(self.due, key=lambda i: (self.due[i], i)) == index)
        self.time.now = max(self.time.now, self.due[index])

    @contextlib.contextmanager
    def of(self, index):
        with self.changed:
            self.wait_turn(index)
        try:
            yield
        finally:
            with self.changed:
                del self.due[index]
                self.changed.notify_all()

    def pacing(self, index):
        def sleep(seconds):
            with self.changed:
                self.due[index] = self.time.now + seconds
                self.changed.notify_all()
                self.wait_turn(index)

        return admission.Pacing(self.time, sleep, lambda limit: index * limit / len(self.due))


class FakeProc:
    def __init__(self, root):
        self.root = root
        self.load(1.0)
        self.memory(8 * GIB_KIB, 6 * GIB_KIB)

    def load(self, load1, runnable=1):
        (self.root / "loadavg").write_text(f"{load1:.2f} 1.00 1.00 {runnable}/300 9\n")

    def memory(self, total, available):
        (self.root / "meminfo").write_text(f"MemTotal: {total} kB\nMemAvailable: {available} kB\n")


class AdmissionTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        root = Path(self.directory.name)
        (root / "proc").mkdir()
        self.proc = FakeProc(root / "proc")
        self.time = FakeTime(self.proc)
        self.stamp = root / "slots" / admission.STAMP_NAME
        self.limits = admission.AdmissionLimits(
            max_load_per_core=2.0,
            max_runnable_per_core=2.0,
            band=0.25,
            settle_seconds=30,
            jitter_seconds=4,
            poll_seconds=5,
            max_wait_seconds=120,
        )

    def tearDown(self):
        self.directory.cleanup()

    def gate(self, limits=None, pacing=None, quiet=None):
        probe = host.HostProbe(self.proc.root, cores=CORES, clock=self.time, ticks_per_second=100)
        return admission.Admission(
            probe,
            limits or self.limits,
            admission.SettleStamp(self.stamp, wall=self.time),
            pacing or admission.Pacing(self.time, self.time.sleep, lambda limit: limit / 2),
            quiet,
        )

    def test_an_idle_host_admits_at_once(self):
        result = self.gate().admit()
        self.assertEqual(result, admission.Admitted(0.0))
        self.assertEqual(self.time.sleeps, [])

    def test_waits_over_the_limit_and_starts_below_the_band(self):
        self.proc.load(10.0)
        self.time.schedule = [(1_010.0, 7.0), (1_030.0, 5.5)]
        seen = []
        result = self.gate().admit(seen.append)
        self.assertEqual(seen, [["load 2.50 per core"]])
        self.assertEqual(result.forced, "")
        self.assertEqual(result.waited, 35.0)
        self.assertTrue(all(delay == 7.0 for delay in self.time.sleeps))

    def test_runnable_and_memory_count_too(self):
        self.proc.load(1.0, runnable=9)
        self.proc.memory(8 * GIB_KIB, GIB_KIB)
        sample = host.HostProbe(self.proc.root, cores=CORES).sample()
        reasons = admission.pressure_reasons(sample, 8 * GIB_KIB, admission.AdmissionLimits())
        self.assertEqual(reasons, ["runnable 2.25 per core", "MemAvailable 12%"])

    def test_reserved_memory_counts_as_taken(self):
        self.proc.memory(8 * GIB_KIB, 3 * GIB_KIB)
        sample = host.HostProbe(self.proc.root, cores=CORES).sample()
        limits = admission.AdmissionLimits()
        self.assertEqual(admission.pressure_reasons(sample, 8 * GIB_KIB, limits), [])
        reasons = admission.pressure_reasons(sample, 8 * GIB_KIB, limits, 1.0, 2 * GIB_KIB)
        self.assertEqual(reasons, ["MemAvailable 12%"])

    def test_psi_counts_where_the_kernel_has_it(self):
        (self.proc.root / "pressure").mkdir()
        (self.proc.root / "pressure/cpu").write_text("some avg10=45.00 avg60=1 avg300=1 total=1\n")
        sample = host.HostProbe(self.proc.root, cores=CORES).sample()
        reasons = admission.pressure_reasons(sample, None, admission.AdmissionLimits())
        self.assertEqual(reasons, ["psi cpu 45.00"])

    def test_a_quiet_host_skips_the_settle_window(self):
        self.gate().admit()
        self.assertEqual(self.gate().admit(), admission.Admitted(0.0))
        self.assertEqual(self.time.sleeps, [])

    def test_hysteresis_holds_back_a_second_waiter(self):
        self.proc.load(4.0)
        first = self.gate().admit()
        second = self.gate().admit()
        self.assertEqual(first.waited, 0.0)
        self.assertEqual(self.time.sleeps, [32.0])
        self.assertEqual(second, admission.Admitted(32.0))

    def test_the_second_waiter_samples_again_after_the_settle_window(self):
        self.proc.load(4.0)
        self.gate().admit()
        self.time.schedule = [(1_001.0, 7.0)]
        seen = []
        self.gate().admit(seen.append)
        self.assertEqual(seen, [["load 1.75 per core"]])
        self.assertEqual(self.time.sleeps[0], 32.0)

    def test_the_maximum_wait_starts_the_step_anyway(self):
        self.proc.load(40.0)
        result = self.gate().admit()
        self.assertEqual(result.waited, 120.0)
        self.assertEqual(result.forced, "load 10.00 per core")
        self.assertLessEqual(sum(self.time.sleeps), 120.0)
        self.assertEqual(self.stamp.read_text().strip(), "1120.0")

    def test_a_quiet_step_waits_for_its_own_load_while_others_start(self):
        self.proc.load(3.0)
        self.time.schedule = [(1_030.0, 1.4)]
        seen = []
        gate = self.gate(quiet={"timing": 0.5})
        self.assertEqual(gate.admit(step="build"), admission.Admitted(0.0))
        result = gate.admit(seen.append, step="timing")
        self.assertEqual(seen, [["load 0.75 per core"]])
        self.assertEqual(result, admission.Admitted(35.0))

    def test_a_quiet_step_starts_after_the_maximum_wait(self):
        self.proc.load(3.0)
        result = self.gate(quiet={"timing": 0.5}).admit(step="timing")
        self.assertEqual(result, admission.Admitted(120.0, "load 0.75 per core"))

    def test_steps_that_reach_the_maximum_wait_together_start_one_per_settle_window(self):
        self.proc.load(40.0)
        waiting = 4
        turns = Turns(self.time, waiting)
        admitted = []

        def wait_for_room(index):
            with turns.of(index):
                forced = self.gate(pacing=turns.pacing(index)).admit().forced
                admitted.append((self.time.now, forced))

        threads = [threading.Thread(target=wait_for_room, args=(i,)) for i in range(waiting)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(THREAD_SECONDS)
        starts = [at for at, _ in admitted]
        self.assertEqual(len(starts), waiting)
        self.assertEqual(starts[0], 1_000.0 + self.limits.max_wait_seconds)
        gaps = [later - earlier for earlier, later in itertools.pairwise(starts)]
        self.assertTrue(all(gap >= self.limits.settle_seconds for gap in gaps), gaps)
        self.assertEqual({forced for _, forced in admitted}, {"load 10.00 per core"})

    def test_an_unreadable_proc_admits(self):
        (self.proc.root / "loadavg").unlink()
        self.assertEqual(self.gate().admit(), admission.Admitted(0.0))

    def test_environment_turns_admission_off_or_places_the_stamp(self):
        limits = admission.AdmissionLimits()
        fallback = Path(self.directory.name)
        self.assertIsNone(
            admission.Admission.from_environment({"BAUKIT_GATE_ADMISSION": "off"}, limits, fallback)
        )
        self.assertIsNone(admission.Admission.from_environment({}, None, fallback))
        environment = {
            "BAUKIT_GATE_HOST_PROC": str(self.proc.root),
            "BAUKIT_HEAVY_SLOT_DIR": "/slots",
        }
        made = admission.Admission.from_environment(environment, limits, fallback)
        self.assertEqual(made.stamp.path, Path("/slots") / admission.STAMP_NAME)
        self.assertEqual(made.mem_total_kib, 8 * GIB_KIB)


class SettingsTests(unittest.TestCase):
    def error(self, table):
        return admission.admission_error({"quality": {"admission": table}})

    def test_known_keys_pass_and_build_limits(self):
        table = {"max_load_per_core": 2, "band": 0.1, "enabled": True}
        self.assertIsNone(self.error(table))
        limits = admission.admission_limits({"quality": {"admission": table}})
        self.assertEqual((limits.max_load_per_core, limits.band), (2.0, 0.1))
        self.assertEqual(admission.admission_limits({}), admission.AdmissionLimits())
        self.assertIsNone(
            admission.admission_limits({"quality": {"admission": {"enabled": False}}})
        )

    def test_unknown_and_invalid_keys_fail(self):
        self.assertEqual(
            self.error({"max_load": 2}), "gate: quality.admission names unknown key max_load"
        )
        self.assertIn("must be a number", self.error({"band": "wide"}))
        self.assertIn("must be a number", self.error({"settle_seconds": -1}))
        self.assertIn("true or false", self.error({"enabled": 1}))
        self.assertIn("below 1", self.error({"band": 1}))
        self.assertIn("above 0", self.error({"poll_seconds": 0}))
        self.assertIn("must be a table", admission.admission_error({"quality": {"admission": 3}}))

    def test_quiet_steps_name_heavy_steps_with_a_lower_load(self):
        def error(quiet, **table):
            settings = {"quality": {"admission": {"quiet_steps": quiet, **table}}}
            self.assertIsNone(admission.admission_error(settings))
            return admission.quiet_steps_error(settings, {"timing", "docs"}, {"docs"})

        self.assertIsNone(error({"timing": 0.5}))
        self.assertIsNone(error({"timing": 2}, max_load_per_core=3))
        self.assertIn("names unknown step nope", error({"nope": 0.5}))
        self.assertIn("docs is a light step", error({"docs": 0.5}))
        self.assertIn("must be a table", error(["timing"]))
        for load in (0, 1.5, True, "low"):
            with self.subTest(load=load):
                self.assertIn("must be above 0 and below 1.5", error({"timing": load}))


if __name__ == "__main__":
    unittest.main()
