import importlib.util
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))


def load(name):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


timing = load("gate_timing")


class Clock:
    def __init__(self, *readings):
        self.readings = list(readings)

    def __call__(self):
        return self.readings.pop(0)


class PrefixTests(unittest.TestCase):
    def test_each_line_gets_the_seconds_since_the_start(self):
        source = io.BytesIO(b"one\ntwo\nlast without newline")
        target = io.BytesIO()
        timing.prefix_lines(source, target, 100.0, Clock(100.04, 112.35, 130.0))
        self.assertEqual(
            target.getvalue(),
            b"[+0.0s] one\n[+12.3s] two\n[+30.0s] last without newline",
        )

    def test_bytes_that_are_not_utf8_pass_through(self):
        target = io.BytesIO()
        timing.prefix_lines(io.BytesIO(b"\xff\xfe\n"), target, 0.0, Clock(1.0))
        self.assertEqual(target.getvalue(), b"[+1.0s] \xff\xfe\n")

    def test_lines_count_from_the_given_start_not_from_the_first_read(self):
        target = io.BytesIO()
        timing.prefix_lines(io.BytesIO(b"first\nsecond\n"), target, 10.0, Clock(10.25, 10.3))
        self.assertEqual(target.getvalue(), b"[+0.2s] first\n[+0.3s] second\n")

    def test_main_refuses_other_arguments(self):
        self.assertEqual(timing.main([]), 2)
        self.assertEqual(timing.main(["prefix"]), 2)
        self.assertEqual(timing.main(["prefix", "soon"]), 2)

    def test_the_start_argument_is_a_monotonic_reading(self):
        self.assertEqual(timing.prefix_start(["prefix", "12.5"]), 12.5)


class PreGateWaitTests(unittest.TestCase):
    def test_wait_is_start_minus_request(self):
        self.assertEqual(
            timing.pre_gate_wait({"BAUKIT_GATE_REQUESTED_AT": "1000.25"}, 1090.5), 90.2
        )

    def test_missing_or_bad_value_is_none(self):
        self.assertIsNone(timing.pre_gate_wait({}, 10.0))
        self.assertIsNone(timing.pre_gate_wait({"BAUKIT_GATE_REQUESTED_AT": "soon"}, 10.0))

    def test_a_request_after_the_start_counts_as_no_wait(self):
        self.assertEqual(timing.pre_gate_wait({"BAUKIT_GATE_REQUESTED_AT": "20"}, 10.0), 0.0)


class WriteTimingsTests(unittest.TestCase):
    def test_document_holds_the_run_and_every_step(self):
        step = timing.StepRecord("a", "fast", cores=2, exit_code=0, status="passed")
        step.lock_waits_s = {"android": 4}
        run = timing.RunRecord("affected", "origin/main", ["a"], 5.0, 7, 1.5, None, {"fast": 7})
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / timing.TIMINGS_JSON
            timing.write_timings(path, run, [step])
            document = json.loads(path.read_text())
            self.assertEqual(sorted(p.name for p in Path(directory).iterdir()), ["timings.json"])
        self.assertEqual(document["version"], 1)
        self.assertEqual(document["run"]["base"], "origin/main")
        self.assertEqual(document["run"]["pre_gate_wait_s"], 1.5)
        self.assertEqual(document["steps"][0]["lock_waits_s"], {"android": 4})
        self.assertFalse(document["steps"][0]["cached"])


class LaneBudgetTests(unittest.TestCase):
    def test_settings_pick_the_mode_and_the_switch(self):
        settings = {"quality": {"lane_budget_seconds": {"full": 600, "enforce": True}}}
        self.assertEqual(timing.lane_budget(settings, "full"), timing.LaneBudget(600, True))
        self.assertEqual(timing.lane_budget(settings, "affected"), timing.LaneBudget(None, True))
        self.assertEqual(timing.lane_budget({}, "full"), timing.LaneBudget(None, False))

    def test_bad_settings_are_named(self):
        cases = {
            "must be a table": {"lane_budget_seconds": 3},
            "unknown key slow": {"lane_budget_seconds": {"slow": 3}},
            "full must be a positive integer": {"lane_budget_seconds": {"full": True}},
            "enforce must be true or false": {"lane_budget_seconds": {"enforce": "yes"}},
        }
        for expected, quality in cases.items():
            self.assertIn(expected, timing.lane_budget_error({"quality": quality}))
        self.assertIsNone(timing.lane_budget_error({}))

    def test_only_lanes_over_the_budget_are_findings(self):
        findings, failures = timing.lane_budget_verdict(
            {"rust": 900, "fast": 100, "ts": 700}, timing.LaneBudget(600, False), "full"
        )
        self.assertEqual(
            findings,
            [
                "gate: warning: lane rust took 900 s, over its 600 s full lane budget by 300 s; "
                "this does not fail the gate while quality.lane_budget_seconds.enforce is false",
                "gate: warning: lane ts took 700 s, over its 600 s full lane budget by 100 s; "
                "this does not fail the gate while quality.lane_budget_seconds.enforce is false",
            ],
        )
        self.assertEqual(failures, [])

    def test_enforced_budget_returns_a_failure(self):
        findings, failures = timing.lane_budget_verdict(
            {"rust": 900, "ts": 700}, timing.LaneBudget(600, True), "full"
        )
        self.assertTrue(all(line.endswith("this fails the gate") for line in findings))
        self.assertEqual(failures, ["lane budget (rust, ts over 600 s)"])

    def test_no_budget_for_the_mode_means_no_findings(self):
        self.assertEqual(
            timing.lane_budget_verdict({"rust": 900}, timing.LaneBudget(None, True), "affected"),
            ([], []),
        )


if __name__ == "__main__":
    unittest.main()
