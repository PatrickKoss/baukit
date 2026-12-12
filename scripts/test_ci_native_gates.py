import re
import textwrap
import unittest
from pathlib import Path

from process_runner import run_process

CI_WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml"
IOS_BUILD = "generated-mobile-ios-build"
IOS_GATE = "generated-mobile-ios-gate"
NOT_GREEN = ("failure", "cancelled", "skipped")


def job_body(name):
    text = CI_WORKFLOW.read_text(encoding="utf-8")
    match = re.search(rf"^  {name}:\n(.*?)(?=^  [a-z0-9-]+:\n|\Z)", text, re.MULTILINE | re.DOTALL)
    if match is None:
        raise AssertionError(f"ci.yml has no job {name}")
    return match.group(1)


def gate_script(name):
    return textwrap.dedent(job_body(name).split("        run: |\n", 1)[1])


class IosGateTests(unittest.TestCase):
    def run_gate(self, relevant, result):
        environment = {"MOBILE_RELEVANT": relevant, "BUILD_RESULT": result, "PATH": "/usr/bin:/bin"}
        return run_process(
            ["bash", "-e", "-c", gate_script(IOS_GATE)],
            env=environment,
            capture_output=True,
            text=True,
        )

    def test_a_build_that_did_not_succeed_fails_the_gate(self):
        for result in NOT_GREEN:
            with self.subTest(result=result):
                gate = self.run_gate("true", result)
                self.assertEqual(gate.returncode, 1, gate.stdout)
                self.assertIn(f"build result was {result}", gate.stderr)

    def test_a_successful_build_or_unrelated_paths_pass_the_gate(self):
        for relevant, result in (("true", "success"), ("false", "skipped")):
            with self.subTest(relevant=relevant, result=result):
                gate = self.run_gate(relevant, result)
                self.assertEqual(gate.returncode, 0, gate.stderr)

    def test_the_gate_runs_whatever_the_build_did_and_reads_its_result(self):
        body = job_body(IOS_GATE)
        self.assertRegex(body, r"(?m)^    if: always\(\)$")
        self.assertIn("MOBILE_RELEVANT: ${{ needs.native-changes.outputs.mobile }}", body)
        self.assertIn(f"BUILD_RESULT: ${{{{ needs.{IOS_BUILD}.result }}}}", body)


if __name__ == "__main__":
    unittest.main()
