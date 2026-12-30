import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from collections.abc import Iterator
from concurrent.futures import Future, ThreadPoolExecutor
from pathlib import Path

from process_runner import run_process
from test_gate_template import TEMPLATES

STRICT_SCRIPTS = TEMPLATES / "__strict__/scripts"
SCRIPTS = (
    *sorted(STRICT_SCRIPTS.glob("gate*.py")),
    STRICT_SCRIPTS / "test-inventory.py",
    TEMPLATES / "scripts/process_runner.py",
    TEMPLATES / "scripts/step_count.py",
)

PROCESSES = min(6, os.cpu_count() or 1)
SUITE_SECONDS = 300
# Nearly every test of these suites starts whole gates and waits for them.
PARTS = {"gate_remote": 4}
TEST_CLASS = re.compile(r"^class (\w+Tests)\(.*?(?=^class |\Z)", re.MULTILINE | re.DOTALL)
TEST_NAME = re.compile(r"^test_template_(\w+)_suite_passes$")


def parts(suite: str) -> list[list[str]]:
    """The test classes for each process of the suite. An empty list runs the whole suite."""
    count = PARTS.get(suite, 1)
    if count == 1:
        return [[]]
    source = (STRICT_SCRIPTS / f"{suite}.test.py").read_text()
    sizes = {match[1]: match[0].count("    def test_") for match in TEST_CLASS.finditer(source)}
    classes: list[list[str]] = [[] for _ in range(count)]
    for name in sorted(sizes, key=sizes.__getitem__, reverse=True):
        min(classes, key=lambda part: sum(sizes[other] for other in part)).append(name)
    return classes


def run_part(
    suite: str, classes: list[str], seconds: float = SUITE_SECONDS
) -> subprocess.CompletedProcess:
    with tempfile.TemporaryDirectory() as directory:
        for source in SCRIPTS:
            shutil.copy(source, directory)
        try:
            return run_process(
                [sys.executable, str(Path(directory) / f"{suite}.test.py"), "-v", *classes],
                capture_output=True,
                text=True,
                check=False,
                timeout=seconds,
            )
        except subprocess.TimeoutExpired as error:
            output = error.stderr or b""
            shown = output if isinstance(output, str) else output.decode(errors="replace")
            raise AssertionError(f"{suite} ran longer than {seconds} s:\n{shown}") from error


def flat(tests: unittest.TestSuite) -> Iterator[unittest.TestCase]:
    for test in tests:
        if isinstance(test, unittest.TestSuite):
            yield from flat(test)
        else:
            yield test


class SideBySide(unittest.TestSuite):
    """Runs the gate suites of the selected tests side by side. Each test waits for its own."""

    def run(self, result, debug=False):
        tests = {
            match[1]: test for test in self if (match := TEST_NAME.match(test.id().split(".")[-1]))
        }
        with ThreadPoolExecutor(PROCESSES) as pool:
            for suite in sorted(tests, key=lambda suite: suite not in PARTS):
                tests[suite].runs = [pool.submit(run_part, suite, part) for part in parts(suite)]
            try:
                return super().run(result, debug)
            finally:
                pool.shutdown(wait=False, cancel_futures=True)


def load_tests(_loader, tests, _pattern):
    return SideBySide(flat(tests))


class GateTemplateTests(unittest.TestCase):
    runs: list[Future] | None = None

    def assert_suite_passes(self, suite: str) -> None:
        if self.runs is None:
            results = [run_part(suite, part) for part in parts(suite)]
        else:
            results = [run.result() for run in self.runs]
        for result in results:
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("OK", result.stderr)

    def test_the_parts_of_a_suite_hold_each_test_class_once(self):
        for suite in PARTS:
            source = (STRICT_SCRIPTS / f"{suite}.test.py").read_text()
            cases = re.findall(r"^class (\w+)\(.*(?:TestCase|GateCase)\):", source, re.MULTILINE)
            tested = sorted(name for name in cases if not name.endswith("Case"))
            self.assertEqual(sorted(name for part in parts(suite) for name in part), tested)

    def test_a_suite_over_its_limit_names_the_test_that_ran(self):
        with self.assertRaisesRegex(AssertionError, r"ran longer than 10 s:\n(?s:.*)test_\w+ "):
            run_part("gate_remote", ["RunTests"], seconds=10)

    def test_every_gate_suite_runs_here(self):
        suites = {
            path.name.removesuffix(".test.py") for path in STRICT_SCRIPTS.glob("gate*.test.py")
        }
        run_here = {
            name.removeprefix("test_template_").removesuffix("_suite_passes")
            for name in dir(self)
            if name.startswith("test_template_")
        }
        self.assertEqual(run_here, suites)

    def test_template_gate_suite_passes(self):
        self.assert_suite_passes("gate")

    def test_template_gate_admission_suite_passes(self):
        self.assert_suite_passes("gate_admission")

    def test_template_gate_compiler_suite_passes(self):
        self.assert_suite_passes("gate_compiler")

    def test_template_gate_counts_suite_passes(self):
        self.assert_suite_passes("gate_counts")

    def test_template_gate_disk_suite_passes(self):
        self.assert_suite_passes("gate_disk")

    def test_template_gate_host_suite_passes(self):
        self.assert_suite_passes("gate_host")

    def test_template_gate_images_suite_passes(self):
        self.assert_suite_passes("gate_images")

    def test_template_gate_keeper_suite_passes(self):
        self.assert_suite_passes("gate_keeper")

    def test_template_gate_locks_suite_passes(self):
        self.assert_suite_passes("gate_locks")

    def test_template_gate_main_branch_suite_passes(self):
        self.assert_suite_passes("gate_main_branch")

    def test_template_gate_readers_suite_passes(self):
        self.assert_suite_passes("gate_readers")

    def test_template_gate_remote_suite_passes(self):
        self.assert_suite_passes("gate_remote")

    def test_template_gate_results_suite_passes(self):
        self.assert_suite_passes("gate_results")

    def test_template_gate_sched_suite_passes(self):
        self.assert_suite_passes("gate_sched")

    def test_template_gate_timing_suite_passes(self):
        self.assert_suite_passes("gate_timing")


if __name__ == "__main__":
    unittest.main()
