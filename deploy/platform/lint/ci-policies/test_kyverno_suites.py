import json
import re
import shutil
import tempfile
import unittest
from pathlib import Path

import kyverno_suites as ks

SUITE = "chart-source-interval"
FAIL_ROW = re.compile(
    r"^  - isValidatingPolicy: true\n(?:    .*\n)*?    result: fail\n", re.MULTILINE
)


def row(policy: str, result: str, *, generating: bool = False, resources: int = 1) -> dict:
    found = {"policy": policy, "result": result, "resources": [f"r{n}" for n in range(resources)]}
    if generating:
        found["isGeneratingPolicy"] = True
    return found


def tables(*rows: list[dict]) -> str:
    return "".join(f"Loading test ...\n  Checking results ...\n\n{json.dumps(r)}\n" for r in rows)


class ExpectationsTest(unittest.TestCase):
    def expect(self, *rows: dict) -> list[str]:
        found = ks.Expectations()
        for item in rows:
            found.add(item)
        return found.problems(Path("suite"))

    def test_suite_without_a_fail_row_is_a_problem(self) -> None:
        problems = self.expect(row("a", "pass"), row("a", "skip", resources=3))
        self.assertEqual(len(problems), 1)
        self.assertIn("no test row expects a fail", problems[0])

    def test_policy_without_a_fail_row_is_a_problem(self) -> None:
        problems = self.expect(row("a", "fail"), row("b", "pass"))
        self.assertEqual(problems, ["suite: policy b has no test row that expects a fail"])

    def test_policy_with_a_fail_row_in_another_test_passes(self) -> None:
        self.assertEqual(self.expect(row("a", "pass"), row("a", "fail")), [])

    def test_generating_policy_needs_no_fail_row(self) -> None:
        problems = self.expect(row("a", "fail"), row("gen", "pass", generating=True))
        self.assertEqual(problems, [])

    def test_rows_count_their_resources(self) -> None:
        found = ks.Expectations()
        found.add(row("a", "fail", resources=3))
        self.assertEqual(found.counts["fail"], 3)


class ParseResultsTest(unittest.TestCase):
    def test_collects_every_test_table(self) -> None:
        output = tables([{"RESULT": "Pass"}], [{"RESULT": "Pass"}, {"RESULT": "Fail"}])
        rows = ks.parse_results(output)
        self.assertEqual([r["RESULT"] for r in rows or []], ["Pass", "Pass", "Fail"])

    def test_output_without_a_table_is_none(self) -> None:
        self.assertIsNone(ks.parse_results("Error: no tests found\n"))

    def test_broken_table_is_none(self) -> None:
        self.assertIsNone(ks.parse_results('Checking\n[{"RESULT": \n'))


class KyvernoSuiteTest(unittest.TestCase):
    """Runs the pinned kyverno and helm, as validate.sh and kyverno-policies.sh put them on PATH."""

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.suite = root / "tests"
        shutil.copytree(ks.run_ci_policies.HERE / "tests" / SUITE, self.suite / SUITE)
        (root / "policies").mkdir()
        shutil.copy(ks.run_ci_policies.HERE / "policies" / f"{SUITE}.yaml", root / "policies")

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_suite_with_fail_rows_passes(self) -> None:
        self.assertEqual(ks.check_suite(self.suite, ks.run_ci_policies.run_command), [])

    def test_suite_without_fail_rows_fails_although_kyverno_passes_it(self) -> None:
        test_file = self.suite / SUITE / ks.TEST_FILE
        without_fails, removed = FAIL_ROW.subn("", test_file.read_text())
        self.assertEqual(removed, 3)
        test_file.write_text(without_fails)
        code, _ = ks.run_ci_policies.run_command(["kyverno", "test", str(self.suite)])
        self.assertEqual(code, 0)
        problems = ks.check_suite(self.suite, ks.run_ci_policies.run_command)
        self.assertEqual(len(problems), 1)
        self.assertIn("no test row expects a fail", problems[0])

    def test_wrong_expectation_fails(self) -> None:
        test_file = self.suite / SUITE / ks.TEST_FILE
        text = test_file.read_text().replace(
            "resources: [daily]\n    result: pass", "resources: [daily]\n    result: fail"
        )
        test_file.write_text(text)
        problems = ks.check_suite(self.suite, ks.run_ci_policies.run_command)
        self.assertTrue(any("kyverno test exited" in problem for problem in problems), problems)


if __name__ == "__main__":
    unittest.main()
