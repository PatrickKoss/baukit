import re
import textwrap
import unittest
from pathlib import Path

from process_runner import run_process

CI_WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml"
IOS_JOBS = (
    ("generated-mobile-ios", "mobile"),
    ("expo-sqlite-ios", "sqlite"),
    ("expo-notifications-ios", "notifications"),
)
IOS_FLOWS = "generated-mobile-ios-e2e"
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
    def run_gate(self, job, output, relevant, result):
        environment = {
            f"{output.upper()}_RELEVANT": relevant,
            "BUILD_RESULT": result,
            "PATH": "/usr/bin:/bin",
        }
        return run_process(
            ["bash", "-e", "-c", gate_script(f"{job}-gate")],
            env=environment,
            capture_output=True,
            text=True,
        )

    def test_a_build_that_did_not_succeed_fails_the_gate(self):
        for job, output in IOS_JOBS:
            for result in NOT_GREEN:
                with self.subTest(job=job, result=result):
                    gate = self.run_gate(job, output, "true", result)
                    self.assertEqual(gate.returncode, 1, gate.stdout)
                    self.assertIn(f"result was {result}", gate.stderr)

    def test_a_successful_build_or_unrelated_paths_pass_the_gate(self):
        for job, output in IOS_JOBS:
            for relevant, result in (("true", "success"), ("false", "skipped")):
                with self.subTest(job=job, relevant=relevant, result=result):
                    gate = self.run_gate(job, output, relevant, result)
                    self.assertEqual(gate.returncode, 0, gate.stderr)

    def test_the_gate_runs_whatever_the_build_did_and_reads_its_result(self):
        for job, output in IOS_JOBS:
            with self.subTest(job=job):
                body = job_body(f"{job}-gate")
                self.assertRegex(body, r"(?m)^    if: always\(\)$")
                self.assertIn(
                    f"{output.upper()}_RELEVANT: ${{{{ needs.native-changes.outputs.{output} }}}}",
                    body,
                )
                self.assertIn(f"BUILD_RESULT: ${{{{ needs.{job}-build.result }}}}", body)

    def test_the_flows_run_nightly_and_the_gate_does_not_wait_for_them(self):
        self.assertRegex(job_body(IOS_FLOWS), r"(?m)^    if: github\.event_name == 'schedule'$")
        self.assertNotIn("continue-on-error", job_body(IOS_FLOWS))
        self.assertNotIn(IOS_FLOWS, job_body("generated-mobile-ios-gate"))


if __name__ == "__main__":
    unittest.main()
