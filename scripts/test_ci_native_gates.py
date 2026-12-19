import re
import textwrap
import unittest
from pathlib import Path

from process_runner import run_process

CI_WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml"
SUMMARY_JOB = "ci-summary"
NATIVE_GATES = (
    ("generated-mobile-android", "mobile", "native_android"),
    ("generated-mobile-ios", "mobile", "native_android"),
    ("expo-device-android", "device", "expo_device"),
    ("expo-device-ios", "device", "expo_device"),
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


def result_var(job):
    return f"{job.upper().replace('-', '_')}_RESULT"


class NativeGateSummaryTests(unittest.TestCase):
    def run_summary(self, overrides):
        environment = {
            "PLAN_RESULT": "success",
            "MOBILE_RELEVANT": "false",
            "DEVICE_RELEVANT": "false",
            **{result_var(job): "skipped" for job, _, _ in NATIVE_GATES},
            "PATH": "/usr/bin:/bin",
            **overrides,
        }
        return run_process(
            ["bash", "-e", "-c", gate_script(SUMMARY_JOB)],
            env=environment,
            capture_output=True,
            text=True,
        )

    def test_a_failed_plan_job_fails_the_gate(self):
        for result in NOT_GREEN:
            with self.subTest(result=result):
                gate = self.run_summary({"PLAN_RESULT": result})
                self.assertEqual(gate.returncode, 1, gate.stdout)
                self.assertIn(f"Plan job result was {result}", gate.stderr)

    def test_a_build_that_did_not_succeed_fails_the_gate(self):
        for job, output, _ in NATIVE_GATES:
            for result in NOT_GREEN:
                with self.subTest(job=job, result=result):
                    peers = {
                        result_var(other): "success"
                        for other, other_output, _ in NATIVE_GATES
                        if other_output == output and other != job
                    }
                    gate = self.run_summary(
                        {
                            f"{output.upper()}_RELEVANT": "true",
                            **peers,
                            result_var(job): result,
                        }
                    )
                    self.assertEqual(gate.returncode, 1, gate.stdout)
                    self.assertIn(f"result was {result}", gate.stderr)

    def test_a_successful_build_or_unrelated_paths_pass_the_gate(self):
        for output in ("mobile", "device"):
            for relevant, result in (("true", "success"), ("false", "skipped")):
                with self.subTest(output=output, relevant=relevant, result=result):
                    overrides = {
                        f"{output.upper()}_RELEVANT": relevant,
                        **{
                            result_var(job): result
                            for job, job_output, _ in NATIVE_GATES
                            if job_output == output
                        },
                    }
                    gate = self.run_summary(overrides)
                    self.assertEqual(gate.returncode, 0, gate.stderr)

    def test_the_gate_runs_whatever_the_build_did_and_reads_its_result(self):
        body = job_body(SUMMARY_JOB)
        self.assertRegex(body, r"(?m)^    if: always\(\)$")
        self.assertIn("PLAN_RESULT: ${{ needs.plan.result }}", body)
        for job, output, plan_output in NATIVE_GATES:
            with self.subTest(job=job):
                self.assertIn(
                    f"{output.upper()}_RELEVANT: ${{{{ needs.plan.outputs.{plan_output} }}}}",
                    body,
                )
                self.assertIn(
                    f"{result_var(job)}: ${{{{ needs.{job}-build.result }}}}",
                    body,
                )

    def test_the_flows_run_nightly_and_the_gate_does_not_wait_for_them(self):
        self.assertRegex(job_body(IOS_FLOWS), r"(?m)^    if: github\.event_name == 'schedule'$")
        self.assertNotIn("continue-on-error", job_body(IOS_FLOWS))
        self.assertNotIn(IOS_FLOWS, job_body(SUMMARY_JOB))


if __name__ == "__main__":
    unittest.main()
