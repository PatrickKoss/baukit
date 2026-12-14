from __future__ import annotations

import re
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
REPORT_JOB = "report-run"
CRASH_JOB = "report-crash"
WORKFLOWS = (
    ".github/workflows/nightly.yml",
    "templates/common/__strict__/__backend__/.github/workflows/nightly.yml",
)


def nightly_jobs(path: str) -> dict[str, dict]:
    text = re.sub(r"\{% (end)?raw %\}", "", (ROOT / path).read_text())
    return yaml.safe_load(text)["jobs"]


class NightlyWorkflowTests(unittest.TestCase):
    def test_the_report_covers_every_other_job(self):
        for path in WORKFLOWS:
            with self.subTest(path=path):
                jobs = nightly_jobs(path)
                self.assertEqual(set(jobs[REPORT_JOB]["needs"]), set(jobs) - {REPORT_JOB})

    def test_only_scheduled_runs_outside_forks_write_the_issue(self):
        for path in WORKFLOWS:
            with self.subTest(path=path):
                self.assertEqual(
                    nightly_jobs(path)[REPORT_JOB]["if"],
                    "${{ always() && github.event_name == 'schedule' "
                    "&& !github.event.repository.fork }}",
                )

    def test_only_the_reporting_jobs_may_write(self):
        for path in WORKFLOWS:
            with self.subTest(path=path):
                jobs = nightly_jobs(path)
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
        jobs = nightly_jobs(WORKFLOWS[0])
        command = jobs[REPORT_JOB]["steps"][-1]["run"]
        own_issue = command.split("--own-issue ")[1].strip()
        fuzz_jobs, reporter = own_issue.split("=")
        self.assertEqual(reporter, CRASH_JOB)
        crash_needs = jobs[CRASH_JOB]["needs"]
        self.assertEqual(set(fuzz_jobs.split(",")), {crash_needs, jobs[crash_needs]["needs"]})


if __name__ == "__main__":
    unittest.main()
