from __future__ import annotations

import unittest
from pathlib import Path

import yaml
from product_templates import BACKEND_PRODUCT, FULL_PRODUCT, render

ROOT = Path(__file__).resolve().parents[1]
REPORT_JOB = "report-run"
CRASH_JOB = "report-crash"
TEMPLATE = "templates/common/__strict__/__backend__/.github/workflows/nightly.yml"


def workflow_jobs(text: str) -> dict[str, dict]:
    return yaml.safe_load(text)["jobs"]


OWN_JOBS = workflow_jobs((ROOT / ".github/workflows/nightly.yml").read_text())
NIGHTLY_JOBS = {
    "baukit": OWN_JOBS,
    **{
        name: workflow_jobs(render((ROOT / TEMPLATE).read_text(), product))
        for name, product in (("backend product", BACKEND_PRODUCT), ("full product", FULL_PRODUCT))
    },
}


class NightlyWorkflowTests(unittest.TestCase):
    def test_the_report_covers_every_other_job(self):
        for workflow, jobs in NIGHTLY_JOBS.items():
            with self.subTest(workflow):
                self.assertEqual(set(jobs[REPORT_JOB]["needs"]), set(jobs) - {REPORT_JOB})

    def test_only_scheduled_runs_outside_forks_write_the_issue(self):
        for workflow, jobs in NIGHTLY_JOBS.items():
            with self.subTest(workflow):
                self.assertEqual(
                    jobs[REPORT_JOB]["if"],
                    "${{ always() && github.event_name == 'schedule' "
                    "&& !github.event.repository.fork }}",
                )

    def test_only_the_reporting_jobs_may_write(self):
        for workflow, jobs in NIGHTLY_JOBS.items():
            with self.subTest(workflow):
                writers = {
                    name: {
                        scope for scope, access in job["permissions"].items() if access != "read"
                    }
                    for name, job in jobs.items()
                    if name not in (REPORT_JOB, CRASH_JOB)
                }
                self.assertEqual(set().union(*writers.values()), set())
                self.assertEqual(
                    jobs[REPORT_JOB]["permissions"], {"contents": "read", "issues": "write"}
                )

    def test_the_fuzz_jobs_keep_the_crash_issue_as_their_own(self):
        jobs = OWN_JOBS
        command = jobs[REPORT_JOB]["steps"][-1]["run"]
        own_issue = command.split("--own-issue ")[1].strip()
        fuzz_jobs, reporter = own_issue.split("=")
        self.assertEqual(reporter, CRASH_JOB)
        crash_needs = jobs[CRASH_JOB]["needs"]
        self.assertEqual(set(fuzz_jobs.split(",")), {crash_needs, jobs[crash_needs]["needs"]})
        self.assertIn("reported", jobs[CRASH_JOB]["outputs"])
        self.assertIn(
            "--crash-artifact-prefix fuzz-crash-shard-", jobs[CRASH_JOB]["steps"][-1]["run"]
        )


if __name__ == "__main__":
    unittest.main()
