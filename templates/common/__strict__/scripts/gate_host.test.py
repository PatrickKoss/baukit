import importlib.util
import os
import sys
import tempfile
import time
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("gate_host.py")
spec = importlib.util.spec_from_file_location("gate_host", SCRIPT)
host = importlib.util.module_from_spec(spec)
sys.modules["gate_host"] = host
spec.loader.exec_module(host)

TICKS = 100


def stat_line(pid, name, utime, stime):
    return f"{pid} ({name}) R 1 1 1 0 -1 0 0 0 0 0 {utime} {stime} 0 0 20 0 1 0 5\n"


class FakeProc:
    def __init__(self, root: Path):
        self.root = root

    def write(self, relative, text):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def process(self, pid, name, utime, stime=0):
        self.write(f"{pid}/stat", stat_line(pid, name, utime, stime))


class Clock:
    def __init__(self, now=1_000.0):
        self.now = now

    def __call__(self):
        return self.now


class ParserTests(unittest.TestCase):
    def test_loadavg_gives_the_load_and_the_runnable_count(self):
        self.assertEqual(host.parse_loadavg("4.25 3.00 2.00 9/1200 77\n"), (4.25, 9))

    def test_psi_reads_some_avg10(self):
        text = "some avg10=3.25 avg60=1.00 avg300=0.50 total=9\nfull avg10=9.00 avg60=0 avg300=0 total=1\n"
        self.assertEqual(host.parse_psi_some_avg10(text), 3.25)

    def test_stat_keeps_names_with_spaces_and_parentheses(self):
        self.assertEqual(host.parse_stat(stat_line(5, "a (b) c", 7, 3)), ("a (b) c", 10))
        self.assertIsNone(host.parse_stat("5 broken"))


class ProbeTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.proc = FakeProc(Path(self.directory.name))
        self.proc.write("loadavg", "16.00 8.00 4.00 21/800 99\n")
        self.proc.write("meminfo", "MemTotal: 8388608 kB\nMemAvailable: 2097152 kB\n")
        self.clock = Clock()

    def tearDown(self):
        self.directory.cleanup()

    def probe(self):
        return host.HostProbe(self.proc.root, cores=8, clock=self.clock, ticks_per_second=TICKS)

    @unittest.skipUnless(hasattr(os, "sched_setaffinity"), "needs CPU affinity")
    def test_a_gate_tied_to_one_core_compares_the_load_with_every_core_of_the_machine(self):
        allowed = os.sched_getaffinity(0)
        self.addCleanup(os.sched_setaffinity, 0, allowed)
        os.sched_setaffinity(0, {min(allowed)})
        self.assertEqual(host.HostProbe(self.proc.root).sample().cores, os.cpu_count())

    def test_sample_reads_load_memory_and_pressure(self):
        self.proc.write("pressure/cpu", "some avg10=12.50 avg60=0 avg300=0 total=1\n")
        self.proc.write("pressure/io", "some avg10=0.75 avg60=0 avg300=0 total=1\n")
        sample = self.probe().sample()
        self.assertEqual(sample.load1, 16.0)
        self.assertEqual(sample.cores, 8)
        self.assertEqual(sample.load_ratio, 2.0)
        self.assertEqual(sample.runnable, 21)
        self.assertEqual(sample.mem_available_kib, 2097152)
        self.assertEqual(sample.psi, {"cpu": 12.5, "io": 0.75})
        self.assertEqual(
            sample.describe(),
            "load 16.00/8, runnable 21, MemAvailable 2.0 GiB, psi some avg10 cpu 12.50 io 0.75",
        )

    def test_without_proc_pressure_the_sample_has_no_psi(self):
        sample = self.probe().sample()
        self.assertEqual(sample.psi, {})
        self.assertNotIn("psi", sample.describe())

    def test_without_loadavg_there_is_no_sample(self):
        (self.proc.root / "loadavg").unlink()
        self.assertIsNone(self.probe().sample())

    def test_top_five_processes_by_cpu_since_the_last_sample(self):
        for pid in range(1, 8):
            self.proc.process(pid, f"p{pid}", 1_000)
        probe = self.probe()
        self.clock.now += 10
        for pid, used in ((1, 50), (2, 900), (3, 300), (4, 0), (5, 100), (6, 200), (7, 400)):
            self.proc.process(pid, f"p{pid}", 1_000 + used)
        self.proc.process(9, "new", 150)
        top = probe.sample().top
        self.assertEqual([use.pid for use in top], [2, 7, 3, 6, 9])
        self.assertAlmostEqual(top[0].cpu_percent, 90.0)
        self.assertAlmostEqual(top[4].cpu_percent, 15.0)


class SamplerTests(unittest.TestCase):
    def test_sampler_writes_a_line_per_sample_and_picks_the_worst(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = FakeProc(Path(directory) / "proc")
            proc.write("loadavg", "2.00 1.00 1.00 3/10 1\n")
            log = Path(directory) / "host.log"
            sampler = host.HostSampler(host.HostProbe(proc.root, cores=4), log, interval=0.05)
            started = time.time()
            sampler.start()
            deadline = time.monotonic() + 10
            while len(sampler.samples) < 2 and time.monotonic() < deadline:
                time.sleep(0.01)
            proc.write("loadavg", "9.00 1.00 1.00 30/10 1\n")
            count = len(sampler.samples)
            while len(sampler.samples) < count + 2 and time.monotonic() < deadline:
                time.sleep(0.01)
            proc.write("loadavg", "1.00 1.00 1.00 1/10 1\n")
            count = len(sampler.samples)
            while len(sampler.samples) < count + 2 and time.monotonic() < deadline:
                time.sleep(0.01)
            sampler.stop()
            worst = sampler.worst_since(started)
            lines = log.read_text().splitlines()
        self.assertEqual(worst.load1, 9.0)
        self.assertEqual(worst.runnable, 30)
        self.assertEqual(len(lines), len(sampler.samples))
        self.assertTrue(any(line.endswith("load 9.00/4, runnable 30") for line in lines))

    def test_a_step_shorter_than_the_interval_gets_a_sample_at_its_end(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = FakeProc(Path(directory) / "proc")
            proc.write("loadavg", "5.00 1.00 1.00 6/10 1\n")
            log = Path(directory) / "host.log"
            log.write_text("")
            sampler = host.HostSampler(host.HostProbe(proc.root, cores=2), log, interval=3600)
            worst = sampler.worst_since(time.time())
            self.assertEqual(worst.describe(), "load 5.00/2, runnable 6")
            self.assertEqual(log.read_text().count("\n"), 1)

    def test_an_unreadable_proc_root_records_nothing(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "host.log"
            log.write_text("")
            sampler = host.HostSampler(host.HostProbe(Path(directory) / "missing"), log)
            self.assertIsNone(sampler.worst_since(0))
            self.assertEqual(log.read_text(), "")

    def test_environment_selects_the_root_and_the_interval(self):
        sampler = host.HostSampler.from_environment(
            {host.PROC_ROOT_ENV: "/fake", host.INTERVAL_ENV: "2.5"}, Path("host.log")
        )
        self.assertEqual(sampler.probe.root, Path("/fake"))
        self.assertEqual(sampler.interval, 2.5)
        self.assertEqual(host.HostSampler.from_environment({}, Path("h")).interval, 15.0)


if __name__ == "__main__":
    unittest.main()
