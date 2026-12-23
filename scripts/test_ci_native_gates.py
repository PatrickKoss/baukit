import re
import textwrap
import unittest
from pathlib import Path

import yaml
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
CACHE_KEY_INPUTS = ("key", "shared-key", "restore-keys")
EXPRESSION = re.compile(r"\$\{\{(.*?)\}\}")
FILES_TO_HASH = re.compile(r"hashFiles\([^)]*\)")
STRING = re.compile(r"'([^']*)'")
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


def cache_keys(steps):
    for step in steps:
        inputs = step.get("with", {})
        for name in CACHE_KEY_INPUTS:
            yield from str(inputs.get(name, "")).splitlines()


def key_text(key, variables):
    """Returns the literal text a cache key can contain, with each variable the job defines."""
    texts = [EXPRESSION.sub("", key)]
    for expression in EXPRESSION.findall(FILES_TO_HASH.sub("", key)):
        texts += STRING.findall(expression)
        for name in re.findall(r"\benv\.(\w+)", expression):
            value = str(variables.get(name, ""))
            texts.append(EXPRESSION.sub("", value))
            texts += [text for part in EXPRESSION.findall(value) for text in STRING.findall(part)]
    return " ".join(texts)


class CacheKeyTests(unittest.TestCase):
    def test_no_cache_key_can_contain_a_comma(self):
        checked = 0
        for path in sorted(CI_WORKFLOW.parent.glob("*.yml")):
            workflow = yaml.safe_load(path.read_text(encoding="utf-8"))
            for name, job in workflow["jobs"].items():
                variables = {**workflow.get("env", {}), **job.get("env", {})}
                for key in cache_keys(job.get("steps", [])):
                    checked += 1
                    with self.subTest(workflow=path.name, job=name, key=key):
                        self.assertNotIn(",", key_text(key, variables))
        self.assertGreater(checked, 0)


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

    def test_the_flows_run_nightly_or_on_dispatch_and_the_gate_does_not_wait_for_them(self):
        self.assertRegex(
            job_body(IOS_FLOWS),
            r"(?m)^    if: github\.event_name == 'schedule'"
            r" \|\| github\.event_name == 'workflow_dispatch'$",
        )
        self.assertNotIn("continue-on-error", job_body(IOS_FLOWS))
        self.assertNotIn(IOS_FLOWS, job_body(SUMMARY_JOB))


if __name__ == "__main__":
    unittest.main()
