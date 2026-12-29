import importlib.util
import os
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("gate_sched", HERE / "gate_sched.py")
sched = importlib.util.module_from_spec(spec)
sys.modules["gate_sched"] = sched
spec.loader.exec_module(sched)


class HistoryTests(unittest.TestCase):
    def test_keeps_the_last_runs_and_takes_the_median(self):
        history = sched.parse_history("a 900\n")
        for seconds in (100, 120, 110, 2000, 105):
            sched.add_run(history, "a", seconds)
        self.assertEqual(history["a"], [100, 120, 110, 2000, 105])
        self.assertEqual(sched.median_seconds(history["a"]), 110)
        self.assertEqual(sched.parse_history(sched.render_history(history)), history)

    def test_single_value_lines_from_older_gates_still_read(self):
        self.assertEqual(sched.parse_history("a 40\nb 3 5\n"), {"a": [40], "b": [3, 5]})

    def test_malformed_lines_are_dropped(self):
        text = "\na\nb 0\nc 4 x\nd -3\ne 7\n"
        self.assertEqual(sched.parse_history(text), {"e": [7]})
        self.assertEqual(sched.median_seconds([]), 0)


class MergeHistoryTests(unittest.TestCase):
    def test_shared_runs_win_and_local_runs_fill_the_gaps(self):
        merged = sched.merge_history({"a": [100, 200]}, {"a": [5], "b": [7]})
        self.assertEqual(merged, {"a": [100, 200], "b": [7]})


class StartOrderTests(unittest.TestCase):
    def test_the_longest_fitting_waiter_goes_first(self):
        order = sched.StartOrder()
        short = order.join(sched.Priority(10, 0))
        long = order.join(sched.Priority(900, 1))
        order.report(short, True)
        order.report(long, True)
        self.assertFalse(order.turn(short))
        self.assertTrue(order.turn(long))
        order.leave(long)
        self.assertTrue(order.turn(short))

    def test_a_short_step_at_the_head_of_a_long_lane_starts_first(self):
        expected = {"native-android": 300, "expo-sqlite": 90, "expo-notifications": 90}
        expected |= {"cli-check": 5, "cli-tests": 320}
        before = {
            "native-android": [],
            "expo-sqlite": ["native-android"],
            "expo-notifications": ["expo-sqlite"],
            "cli-check": [],
            "cli-tests": ["cli-check"],
        }
        head = sched.remaining_seconds("native-android", before, expected)
        tail = sched.remaining_seconds("cli-tests", before, expected)
        self.assertEqual((head, tail), (480, 320))
        order = sched.StartOrder()
        longer_step = order.join(sched.Priority(tail, 0))
        longer_lane = order.join(sched.Priority(head, 1))
        order.report(longer_step, True)
        order.report(longer_lane, True)
        self.assertFalse(order.turn(longer_step))
        self.assertTrue(order.turn(longer_lane))

    def test_steps_of_other_lanes_that_wait_count_on_the_longest_chain(self):
        expected = {"packages": 0, "check": 25, "browser": 20, "android": 400, "expo": 90}
        before = {
            "packages": [],
            "check": [],
            "browser": ["check"],
            "android": ["packages"],
            "expo": ["android", "check"],
        }
        self.assertEqual(sched.remaining_seconds("packages", before, expected), 490)
        self.assertEqual(sched.remaining_seconds("check", before, expected), 115)

    def test_a_step_without_history_keeps_the_lane_order_fallback(self):
        before = {"a": [], "b": ["a"], "x": ["b"], "c": ["x"]}
        expected = {"b": 40, "c": 60}
        self.assertEqual(sched.remaining_seconds("a", before, expected), 0)
        self.assertEqual(sched.remaining_seconds("b", before, expected), 100)

    def test_the_time_until_a_step_can_start_is_its_longest_chain_of_open_steps(self):
        before = {"install": [], "packages": ["install"], "lint": [], "app": ["packages", "lint"]}
        expected = {"install": 5, "packages": 11, "lint": 40}
        self.assertEqual(sched.seconds_before("app", before, expected, {}), 40)
        self.assertEqual(sched.seconds_before("app", before, expected, {"lint"}), 16)
        self.assertEqual(sched.seconds_before("app", before, expected, before), 0)

    def test_an_open_step_without_history_leaves_the_time_unknown(self):
        before = {"check": [], "app": ["check"]}
        self.assertIsNone(sched.seconds_before("app", before, {}, {}))
        self.assertEqual(sched.seconds_before("app", before, {}, {"check"}), 0)

    def test_a_short_step_fills_the_gap_a_long_minimum_cannot_use(self):
        order = sched.StartOrder()
        long = order.join(sched.Priority(900, 0))
        short = order.join(sched.Priority(10, 1))
        order.report(long, False)
        order.report(short, True)
        self.assertTrue(order.turn(short))

    def test_without_history_lane_order_then_arrival_decides(self):
        order = sched.StartOrder()
        late_lane = order.join(sched.Priority(0, 3))
        early_lane = order.join(sched.Priority(0, 1))
        same_lane = order.join(sched.Priority(0, 1))
        for ticket in (late_lane, early_lane, same_lane):
            order.report(ticket, True)
        self.assertTrue(order.turn(early_lane))
        self.assertFalse(order.turn(same_lane))
        self.assertFalse(order.turn(late_lane))

    def test_a_waiter_with_a_check_is_asked_each_time(self):
        order = sched.StartOrder()
        room = []
        long = order.join(sched.Priority(900, 0), lambda: bool(room))
        short = order.join(sched.Priority(10, 1))
        self.assertTrue(order.turn(short))
        room.append(1)
        self.assertFalse(order.turn(short))
        self.assertTrue(order.turn(long))

    def test_a_starved_top_waiter_stops_backfill_until_it_fits(self):
        now = [0.0]
        order = sched.StartOrder(lambda: now[0])
        long = order.join(sched.Priority(900, 0))
        short = order.join(sched.Priority(10, 1))
        order.report(long, False)
        order.report(short, True)
        self.assertTrue(order.turn(short))
        now[0] = sched.STARVATION_SECONDS
        self.assertFalse(order.turn(short))
        order.report(long, True)
        self.assertTrue(order.turn(long))
        order.leave(long)
        self.assertTrue(order.turn(short))

    def test_a_top_waiter_that_only_held_cores_keep_back_blocks_nobody(self):
        now = [0.0]
        order = sched.StartOrder(lambda: now[0])
        long = order.join(sched.Priority(900, 0))
        emulators = order.join(sched.Priority(10, 1))
        order.report(emulators, True)
        order.report(long, False, held=True)
        now[0] = sched.STARVATION_SECONDS
        self.assertTrue(order.turn(emulators))
        order.report(long, False, held=False)
        self.assertFalse(order.turn(emulators))

    def test_report_says_when_the_fit_changed(self):
        order = sched.StartOrder()
        ticket = order.join(sched.Priority())
        self.assertFalse(order.report(ticket, False))
        self.assertTrue(order.report(ticket, True))
        self.assertFalse(order.report(ticket, True))
        order.leave(ticket)
        self.assertFalse(order.report(ticket, False))
        self.assertTrue(order.turn(ticket))


class StepCostTests(unittest.TestCase):
    def settings(self, table):
        return {"quality": {"step_costs": table}}

    def test_costs_parse_with_defaults(self):
        costs = sched.step_costs(self.settings({"e2e": {"cores": 6, "memory_gb": 2}, "t": {}}))
        self.assertEqual(costs["e2e"], sched.StepCost(6, 2))
        self.assertEqual(costs["e2e"].memory_kib, 2 * 1024 * 1024)
        self.assertEqual(costs["t"], sched.StepCost())
        self.assertEqual(sched.step_costs({}), {})

    def test_invalid_costs_are_refused(self):
        steps, light = {"e2e", "lint"}, {"lint"}
        cases = {
            "gate: quality.step_costs must be a table of step names to cost tables": [],
            "gate: quality.step_costs names unknown step nope": {"nope": {}},
            "gate: quality.step_costs.lint is a light step, which draws no cores": {"lint": {}},
            "gate: quality.step_costs.e2e must be a table with cores and memory_gb": {"e2e": 4},
            "gate: quality.step_costs.e2e names unknown key disk": {"e2e": {"disk": 1}},
            "gate: quality.step_costs.e2e.cores must be an integer of at least 0, got -1": {
                "e2e": {"cores": -1}
            },
            "gate: quality.step_costs.e2e.memory_gb must be an integer of at least 0, got True": {
                "e2e": {"memory_gb": True}
            },
        }
        for message, table in cases.items():
            self.assertEqual(sched.step_costs_error(self.settings(table), steps, light), message)
        valid = self.settings({"e2e": {"cores": 6, "memory_gb": 8}})
        self.assertIsNone(sched.step_costs_error(valid, steps, light))


class RampTests(unittest.TestCase):
    def test_only_steps_inside_the_ramp_window_count(self):
        now = 10_000.0
        running = [(4, now - 1), (8, now - sched.MEMORY_RAMP_SECONDS), (16, now - 299)]
        self.assertEqual(sched.ramping_memory(running, now), 20)
        self.assertEqual(sched.ramping_memory([], now), 0)


class JobserverTests(unittest.TestCase):
    def test_off_unless_the_setting_or_environment_turns_it_on(self):
        on = {"quality": {"jobserver": True}}
        self.assertFalse(sched.jobserver_enabled({}, {}))
        self.assertTrue(sched.jobserver_enabled(on, {}))
        self.assertFalse(sched.jobserver_enabled(on, {sched.JOBSERVER_ENV: "off"}))
        self.assertTrue(sched.jobserver_enabled({}, {sched.JOBSERVER_ENV: "on"}))
        self.assertIsNone(sched.jobserver_error(on))
        self.assertEqual(
            sched.jobserver_error({"quality": {"jobserver": "yes"}}),
            "gate: quality.jobserver must be true or false, got 'yes'",
        )

    def test_the_fifo_holds_the_tokens_and_goes_away(self):
        with tempfile.TemporaryDirectory() as directory:
            with sched.jobserver(3, Path(directory)) as fifo:
                reader = os.open(fifo, os.O_RDONLY | os.O_NONBLOCK)
                try:
                    self.assertEqual(os.read(reader, 16), b"+++")
                finally:
                    os.close(reader)
                environment = {}
                sched.jobserver_environment(environment, fifo, 3)
            self.assertFalse(fifo.exists())
            self.assertEqual(list(Path(directory).iterdir()), [])
        self.assertEqual(environment["MAKEFLAGS"], f"-j4 --jobserver-auth=fifo:{fifo}")
        self.assertEqual(environment["CARGO_MAKEFLAGS"], environment["MAKEFLAGS"])
        self.assertEqual(environment["CARGO_BUILD_JOBS"], "4")


if __name__ == "__main__":
    unittest.main()
