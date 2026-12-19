import contextlib
import io
import os
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import unittest_runner

PASSING = """import time
import unittest


class Passing(unittest.TestCase):
    def test_one(self):
        time.sleep(0.01)

    def test_two(self):
        pass
"""
FAILING = """import unittest


class Failing(unittest.TestCase):
    def test_broken(self):
        self.assertEqual(1, 2, "broken on purpose")
"""
TOOLS = """import os
import unittest
from pathlib import Path


class Tools(unittest.TestCase):
    def test_own_tools_dir(self):
        tools = Path(os.environ["BAUKIT_TOOLS_DIR"])
        self.assertEqual(tools.name, "test_tools")
        self.assertEqual(list(tools.iterdir()), [])
"""


SEEDED_TOOLS = """import os
import unittest
from pathlib import Path


class SeededTools(unittest.TestCase):
    def test_seeded_tool_is_visible_and_writes_stay_isolated(self):
        tools = Path(os.environ["BAUKIT_TOOLS_DIR"])
        self.assertEqual(tools.name, "test_seeded")
        self.assertEqual((tools / "bin/demo").read_text(), "demo-bin")
        self.assertEqual((tools / "markers/demo").read_text(), "1.0.0 deadbeef")
        (tools / "bin/local-only").write_text("temp")
        (tools / "markers/demo").unlink()
"""


class UnittestRunnerTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        self.reports = self.root / "reports"
        self.reports.mkdir()
        self.tests = self.root / "tests"
        self.tests.mkdir()

    def write(self, name, body):
        (self.tests / name).write_text(body)

    def run_runner(self, *arguments):
        stderr = io.StringIO()
        environment = {"BAUKIT_GATE_TEST_REPORT_DIR": str(self.reports)}
        with mock.patch.dict(os.environ, environment), contextlib.redirect_stderr(stderr):
            status = unittest_runner.main(["--start", str(self.tests), "--jobs", "2", *arguments])
        return status, stderr.getvalue()

    def test_counts_every_module_and_writes_the_durations(self):
        self.write("test_a.py", PASSING)
        self.write("test_b.py", PASSING)
        status, output = self.run_runner()
        self.assertEqual(status, 0, output)
        self.assertIn("Ran 4 tests in 2 modules", output)
        durations = (self.reports / "unittest-durations.txt").read_text()
        self.assertIn("test_one (test_a.Passing.test_one)", durations)
        self.assertIn("test_one (test_b.Passing.test_one)", durations)

    def test_a_failure_names_the_module_and_shows_its_output(self):
        self.write("test_a.py", PASSING)
        self.write("test_broken.py", FAILING)
        status, output = self.run_runner()
        self.assertEqual(status, 1)
        self.assertIn("===== FAILED test_broken (exit 1) =====", output)
        self.assertIn("broken on purpose", output)
        self.assertIn("FAILED modules: test_broken", output)

    def test_exclude_and_pattern_split_the_modules(self):
        self.write("test_a.py", PASSING)
        self.write("test_slow_b.py", FAILING)
        status, output = self.run_runner("--exclude", "test_slow_*.py")
        self.assertEqual(status, 0, output)
        self.assertIn("Ran 2 tests in 1 modules", output)
        status, output = self.run_runner("--pattern", "test_slow_*.py")
        self.assertEqual(status, 1)
        self.assertIn("FAILED modules: test_slow_b", output)

    def test_each_module_gets_its_own_empty_tools_dir(self):
        self.write("test_tools.py", TOOLS)
        status, output = self.run_runner()
        self.assertEqual(status, 0, output)

    def test_tools_dir_seeds_each_module_without_mutating_shared_cache(self):
        shared = self.root / "shared-tools"
        (shared / "bin").mkdir(parents=True)
        (shared / "markers").mkdir(parents=True)
        (shared / "bin/demo").write_text("demo-bin")
        (shared / "markers/demo").write_text("1.0.0 deadbeef")
        self.write("test_seeded.py", SEEDED_TOOLS)
        status, output = self.run_runner("--tools-dir", str(shared))
        self.assertEqual(status, 0, output)
        self.assertTrue((shared / "markers/demo").is_file())
        self.assertFalse((shared / "bin/local-only").exists())

    def test_no_matching_module_fails(self):
        status, output = self.run_runner()
        self.assertEqual(status, 1)
        self.assertIn("no modules match", output)


if __name__ == "__main__":
    unittest.main()
