import importlib.util
import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("gate_report", ROOT / "scripts/gate-report.py")
report = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = report
SPEC.loader.exec_module(report)

JUNIT = """<?xml version="1.0" encoding="UTF-8" ?>
<testsuites name="vitest tests" tests="2">
  <testsuite name="src/a.test.ts" tests="2">
    <testcase classname="src/a.test.ts" name="parses &amp; keeps" time="1.250">
    </testcase>
    <testcase classname="src/a.test.ts" name="fast" time="0.010"/>
  </testsuite>
</testsuites>
"""

DURATIONS = """....
Slowest test durations
----------------------------------------------------------------------
3.500s     test_slow (test_x.XTests.test_slow)
0.020s     test_quick (test_x.XTests.test_quick)

Ran 2 tests in 3.6s
"""

LANE_LOG = """
==> rust-tests (4 cores)
[+1.0s]      Running unittests src/lib.rs (target/debug/deps/baukit_core-1234)
[+1.1s] test result: ok. 12 passed; 0 failed; finished in 0.42s
[+2.0s]      Running tests/flows.rs (target/debug/deps/flows-99)
[+9.0s] test result: ok. 3 passed; 0 failed; finished in 6.80s
"""


def timings(steps, **run):
    return {"version": 1, "run": {"wall_s": 30, "pre_gate_wait_s": 12.5, **run}, "steps": steps}


def step(name, seconds, **extra):
    return {
        "name": name,
        "lane": "rust",
        "cached": False,
        "seconds": seconds,
        "queue_s": 0,
        "admission_wait_s": 0,
        "lock_waits_s": {},
        "lease_waits_s": {},
        **extra,
    }


class GateReportTests(unittest.TestCase):
    def make_run(self, root, steps):
        root.mkdir()
        (root / "timings.json").write_text(json.dumps(timings(steps)))
        (root / "tests/ts-check").mkdir(parents=True)
        (root / "tests/ts-check/vitest-a-unit.xml").write_text(JUNIT)
        (root / "tests/scripts-tests").mkdir(parents=True)
        (root / "tests/scripts-tests/unittest-durations.txt").write_text(DURATIONS)
        (root / "rust.log").write_text(LANE_LOG)
        return root

    def run_main(self, *directories):
        output, errors = io.StringIO(), io.StringIO()
        with redirect_stdout(output), redirect_stderr(errors):
            code = report.main([str(directory) for directory in directories])
        return code, output.getvalue(), errors.getvalue()

    def test_one_run_lists_tests_steps_and_waits(self):
        with tempfile.TemporaryDirectory() as directory:
            root = self.make_run(
                Path(directory) / "gate",
                [
                    step("rust-tests", 300, queue_s=40, lock_waits_s={"docker-network": 25}),
                    step("ts-check", 120, admission_wait_s=5, queue_s=5),
                    step("python-lint", None, cached=True),
                ],
            )
            code, output, _ = self.run_main(root)
        self.assertEqual(code, 0)
        lines = output.splitlines()
        tests = lines[: lines.index("")]
        self.assertEqual(tests[0], "slowest 6 tests")
        self.assertRegex(tests[2], r"^\s+6\.80\s+rust-tests\s+cargo binary tests/flows\.rs$")
        self.assertRegex(tests[3], r"3\.50\s+scripts-tests\s+test_x\.XTests\.test_slow$")
        self.assertRegex(tests[4], r"1\.25\s+ts-check\s+src/a\.test\.ts parses & keeps$")
        self.assertIn("cargo binary unittests src/lib.rs", output)
        self.assertRegex(output, r"(?m)^  rust-tests\s+300$")
        self.assertRegex(output, r"(?m)^  python-lint\s+cached$")
        self.assertIn("pre-gate 12.5 s, wall 30 s", output)
        self.assertRegex(output, r"(?m)^  rust-tests\s+40\s+0\s+docker-network 25$")
        self.assertRegex(output, r"(?m)^  ts-check\s+5\s+5\s+-$")

    def test_several_runs_compare_steps_side_by_side(self):
        with tempfile.TemporaryDirectory() as directory:
            before = self.make_run(Path(directory) / "before", [step("rust-tests", 300)])
            after = self.make_run(Path(directory) / "after", [step("rust-tests", 200)])
            code, output, _ = self.run_main(before, after)
        self.assertEqual(code, 0)
        self.assertRegex(output, r"(?m)^  rust-tests\s+300\s+200$")
        self.assertIn(f"waits in {after}", output)
        self.assertRegex(output, rf"(?m)^\s+6\.80\s+rust-tests\s+{before}\s+cargo binary")

    def test_a_step_that_did_not_do_its_check_is_marked(self):
        with tempfile.TemporaryDirectory() as tmp:
            run = self.make_run(Path(tmp) / "run", [step("mutants", 4, status="not tested")])
            self.assertRegex(self.run_main(run)[1], r"(?m)^  mutants\s+4, not tested$")

    def test_an_empty_directory_says_what_is_missing(self):
        with tempfile.TemporaryDirectory() as directory:
            code, output, _ = self.run_main(directory)
        self.assertEqual(code, 0)
        self.assertIn("slowest tests: none recorded", output)
        self.assertIn("slowest steps: no timings.json", output)

    def test_missing_directory_or_no_argument_exits_2(self):
        self.assertEqual(self.run_main("/nonexistent/gate")[0], 2)
        self.assertEqual(self.run_main()[0], 2)

    def test_limit_keeps_the_slowest_tests(self):
        run = report.Run("r", tests=[report.TestTime("r", "s", f"t{i}", i) for i in range(60)])
        lines = report.slowest_tests([run])
        self.assertEqual(lines[0], "slowest 50 tests")
        self.assertRegex(lines[2], r"59\.00\s+s\s+t59$")
        self.assertEqual(len(lines), 52)


if __name__ == "__main__":
    unittest.main()
