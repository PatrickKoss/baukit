import importlib
import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
counts = importlib.import_module("gate_counts")

PASSING_TEST = """import unittest


class Passing(unittest.TestCase):
    def test_passes(self):
        pass

    @unittest.skip("not here")
    def test_skipped(self):
        pass
"""


def playwright_report(expected=0, skipped=0):
    stats = {"expected": expected, "skipped": skipped, "unexpected": 0, "flaky": 0}
    return json.dumps({"stats": stats})


class StepTest(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.work = Path(work.name)
        self.file = self.work / "counts"
        self.settings = self.work / "baukit.toml"
        self.settings.write_text("[quality]\n")
        patch = mock.patch.dict(os.environ, {counts.COUNTS_VARIABLE: str(self.file)})
        patch.start()
        self.addCleanup(patch.stop)

    def run_command(self, *arguments):
        output, errors = io.StringIO(), io.StringIO()
        with redirect_stdout(output), redirect_stderr(errors):
            status = counts.main(list(arguments))
        return status, output.getvalue(), errors.getvalue()

    def finish(self):
        return self.run_command("finish", "lint", str(self.settings))

    def write(self, name, text):
        path = self.work / name
        path.write_text(text)
        return str(path)


class VerdictTests(StepTest):
    def test_the_records_of_a_step_add_up(self):
        for record in (["checked", "3", "files"], ["checked", "2", "files"]):
            self.assertEqual(self.run_command(*record)[0], 0)
        self.run_command("skipped", "1", "too", "large")
        status, output, _ = self.finish()
        self.assertEqual(
            (status, output), (0, "gate: lint checked 5, skipped 1 (5 files; 1 too large)\n")
        )
        found = counts.StepCounts(**json.loads((self.work / "lint.json").read_text()))
        self.assertEqual((found.checked, found.skipped), (5, 1))

    def test_a_step_that_checks_nothing_fails(self):
        cases = {
            "": "lint reported no count",
            "checked 0 files\n": "lint checked 0 files",
            "checked 4 crates\nchecked 0 files\n": "lint checked 0 files",
            "skipped 4 unchanged\n": "lint checked nothing",
        }
        for records, problem in cases.items():
            with self.subTest(records=records):
                self.file.write_text(records)
                status, output, errors = self.finish()
                self.assertEqual((status, output), (1, ""))
                self.assertIn(problem, errors)
                self.assertFalse((self.work / "lint.json").exists())

    def test_a_shard_without_a_test_passes_and_names_the_whole_step(self):
        listing = self.write("list.json", playwright_report(skipped=7))
        report = self.write("report.json", playwright_report())
        self.run_command("playwright-shard", listing, report)
        self.run_command("playwright", report)
        status, output, errors = self.finish()
        self.assertEqual(status, 0, errors)
        self.assertIn("shard with 0 of 7 tests", output)

    def test_the_settings_allow_an_empty_step_with_a_reason(self):
        self.settings.write_text('[quality.allow_empty]\nlint = "no file yet"\n')
        self.run_command("checked", "0", "files")
        self.assertEqual(self.finish()[:2], (0, "gate: lint checked 0, skipped 0 (no file yet)\n"))

    def test_the_settings_do_not_allow_a_step_without_a_report(self):
        self.settings.write_text('[quality.allow_empty]\nlint = "no file yet"\n')
        self.assertEqual(self.finish()[0], 1)

    def test_a_run_with_nothing_to_do_passes_with_its_reason(self):
        self.run_command("empty", "the", "change", "touches", "no", "spec")
        self.assertIn("checked 0, skipped 0 (the change touches no spec)", self.finish()[1])

    def test_a_step_that_cannot_count_is_listed(self):
        self.run_command("uncounted", "prints text")
        self.assertEqual(self.finish()[1], "gate: lint not counted: prints text\n")
        listed = counts.uncounted_steps(
            {"lint": counts.read_counts(self.work.parent, "x"), "b": None}
        )
        self.assertEqual(listed, [])
        found = counts.StepCounts(0, 0, "", "prints text")
        self.assertEqual(counts.uncounted_steps({"lint": found}), ["lint (prints text)"])

    def test_malformed_records_are_rejected(self):
        for record in (["checked", "many", "files"], ["checked", "3"], ["empty", " "]):
            with self.subTest(record=record):
                self.assertEqual(self.run_command(*record)[0], 1)
        self.assertFalse(self.file.exists())


class AllowEmptyTests(unittest.TestCase):
    def test_entries_name_known_steps_and_give_a_reason(self):
        cases = (
            ({"lint": "none yet"}, None),
            ({"lnit": "none yet"}, "names unknown steps: lnit"),
            ({"lint": " "}, "gives no reason for: lint"),
            ({"lint": True}, "gives no reason for: lint"),
            (["lint"], "must be a table"),
        )
        for table, problem in cases:
            with self.subTest(table=table):
                error = counts.allow_empty_error({"quality": {"allow_empty": table}}, ["lint"])
                self.assertEqual(error, None) if problem is None else self.assertIn(problem, error)


class ReportTests(StepTest):
    def records(self):
        return self.file.read_text()

    def test_junit(self):
        report = self.write(
            "junit.xml",
            '<testsuites><testsuite><testcase name="a"/><testcase name="b"><skipped/></testcase>'
            '</testsuite><testcase name="c"/></testsuites>',
        )
        self.run_command("junit", report)
        self.assertEqual(self.records(), "checked 2 tests\nskipped 1 skipped by the test run\n")

    def test_jest(self):
        report = {"numTotalTests": 5, "numPendingTests": 1, "numTodoTests": 1}
        self.run_command("jest", self.write("jest.json", json.dumps(report)))
        self.assertEqual(self.records(), "checked 3 tests\nskipped 2 skipped by the test run\n")

    def test_playwright(self):
        stats = {"expected": 4, "unexpected": 0, "flaky": 1, "skipped": 2}
        self.run_command("playwright", self.write("pw.json", json.dumps({"stats": stats})))
        self.assertEqual(self.records(), "checked 5 tests\nskipped 2 skipped by the test run\n")

    def test_turbo_reads_the_newest_summary(self):
        runs = self.work / ".turbo" / "runs"
        runs.mkdir(parents=True)
        for index, attempted in enumerate((7, 9)):
            path = runs / f"{attempted}.json"
            path.write_text(json.dumps({"execution": {"attempted": attempted, "cached": 2}}))
            os.utime(path, (index, index))
        self.run_command("turbo", str(self.work))
        self.assertEqual(self.records(), "checked 9 turbo tasks, 2 of them from its cache\n")

    def test_a_missing_or_broken_report_fails(self):
        self.assertEqual(self.run_command("junit", str(self.work / "none.xml"))[0], 1)
        self.assertEqual(self.run_command("junit", self.write("bad.xml", "<testsuite"))[0], 1)
        typed = self.write("typed.xml", "<!DOCTYPE testsuite><testsuite><testcase/></testsuite>")
        self.assertEqual(self.run_command("junit", typed)[0], 1)
        self.assertFalse(self.file.exists())

    def test_a_run_limited_to_the_change_may_find_nothing(self):
        stats = {"expected": 0, "unexpected": 0, "flaky": 0, "skipped": 0}
        empty = self.write("pw.json", json.dumps({"stats": stats}))
        missing = str(self.work / "none.json")
        for report in (empty, missing):
            with self.subTest(report=report):
                self.file.unlink(missing_ok=True)
                self.run_command("--or-empty", "no changed spec", "playwright", report)
                self.assertEqual(self.records(), "empty no changed spec\n")

    def test_files_outside_git(self):
        for name in ("a.ts", "src/b.ts", "node_modules/c.ts", "src/config.ts", "d.py"):
            path = self.work / name
            path.parent.mkdir(exist_ok=True)
            path.write_text("")
        previous = Path.cwd()
        self.addCleanup(os.chdir, previous)
        os.chdir(self.work)
        self.run_command("files", "TypeScript files", "*.ts", ":!*/config.ts")
        self.assertEqual(self.records(), "checked 2 TypeScript files\n")


class TestFileTests(StepTest):
    def test_the_tests_of_each_file_are_counted(self):
        first, second = self.write("a.test.py", PASSING_TEST), self.write("b.py", PASSING_TEST)
        status, _, errors = self.run_command("tests", first, second)
        self.assertEqual(status, 0, errors)
        self.assertEqual(
            self.file.read_text(), "checked 2 tests\nskipped 2 skipped by the test run\n"
        )

    def test_a_failing_or_empty_file_fails(self):
        failing = self.write(
            "failing.py", PASSING_TEST.replace("        pass\n", "        self.fail()\n", 1)
        )
        for path in (failing, self.write("empty.py", "import unittest\n")):
            with self.subTest(path=path):
                self.assertEqual(self.run_command("tests", path)[0], 1)
        self.assertFalse(self.file.exists())

    def test_discovered_tests_do_not_see_the_counts_file(self):
        body = 'import os\n\nos.environ["SEEN"] = os.environ.get("BAUKIT_GATE_COUNTS", "none")\n'
        self.write("test_discovered_by_gate_counts.py", body + PASSING_TEST)
        with mock.patch.dict(os.environ, {"SEEN": ""}):
            status = self.run_command("discover", str(self.work), "test_discovered*.py")[0]
            self.assertEqual((status, os.environ["SEEN"]), (0, "none"))
        self.assertIn("checked 1 tests", self.file.read_text())

    def test_a_failing_discovered_test_fails(self):
        failing = PASSING_TEST.replace("        pass\n", "        self.fail()\n", 1)
        self.write("test_failing_discovered_by_gate_counts.py", failing)
        self.assertEqual(self.run_command("discover", str(self.work), "test_failing_*.py")[0], 1)
        self.assertFalse(self.file.exists())


if __name__ == "__main__":
    unittest.main()
