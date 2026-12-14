#!/usr/bin/env python3

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("nightly-issue.py")
RUN_URL = "https://github.com/acme/shop/actions/runs/7"
TITLE = "The nightly run is red"
OWN_ISSUE = ("--own-issue", "targets,fuzz=report-crash")
FAKE_GH = """
import json, os, pathlib, sys
state = pathlib.Path(os.environ["FAKE_GH_STATE"])
issues = json.loads(state.read_text())
command, arguments = sys.argv[2], sys.argv[3:]
options = dict(zip(arguments, arguments[1:]))
if command == "list":
    found = [i for i in issues if i["state"] == options["--state"] and i["app"] == options["--app"]]
    print(json.dumps([{"number": i["number"], "title": i["title"]} for i in found]))
elif command == "create":
    new = {"number": len(issues) + 1, "title": options["--title"], "texts": [options["--body"]]}
    issues.append({**new, "state": "open", "app": "github-actions"})
else:
    issue = next(i for i in issues if str(i["number"]) == arguments[0])
    issue["texts"].append(options["--body" if command == "comment" else "--comment"])
    if command == "close":
        issue["state"] = "closed"
state.write_text(json.dumps(issues))
"""


class NightlyIssueTest(unittest.TestCase):
    def setUp(self) -> None:
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        self.state = root / "issues.json"
        self.state.write_text("[]")
        self.bin = root / "bin"
        self.bin.mkdir()
        self.fake_gh(f"#!{sys.executable}{FAKE_GH}")

    def fake_gh(self, program: str) -> None:
        path = self.bin / "gh"
        path.write_text(program)
        path.chmod(0o755)

    def run_night(
        self, *arguments: str, code: int = 0, **results: str
    ) -> subprocess.CompletedProcess[str]:
        needs = {
            job.replace("_", "-"): {"result": result, "outputs": {}}
            for job, result in results.items()
        }
        result = subprocess.run(
            [sys.executable, str(SCRIPT), *arguments],
            env={
                **os.environ,
                "PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}",
                "FAKE_GH_STATE": str(self.state),
                "NEEDS": json.dumps(needs),
                "RUN_URL": RUN_URL,
            },
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, code, result.stderr)
        return result

    def issues(self) -> list[dict]:
        return json.loads(self.state.read_text())

    def only_issue(self) -> dict:
        (issue,) = self.issues()
        return issue

    def test_a_red_run_opens_one_issue_with_the_failed_jobs_and_the_run(self) -> None:
        self.run_night(proofs="failure", mutants="cancelled", fuzz="success", crash="skipped")
        issue = self.only_issue()
        self.assertEqual(issue["title"], TITLE)
        (text,) = issue["texts"]
        self.assertIn(RUN_URL, text)
        self.assertIn("- `proofs`: failure\n- `mutants`: cancelled", text)
        self.assertNotIn("fuzz", text)
        self.assertNotIn("crash", text)

    def test_the_next_red_run_updates_the_open_issue(self) -> None:
        self.run_night(proofs="failure")
        self.run_night(proofs="success", mutants="failure")
        issue = self.only_issue()
        self.assertEqual(issue["state"], "open")
        self.assertIn("- `mutants`: failure", issue["texts"][1])

    def test_a_green_run_closes_the_issue_and_a_later_red_one_opens_another(self) -> None:
        self.run_night(proofs="failure")
        self.run_night(proofs="success", crash="skipped")
        issue = self.only_issue()
        self.assertEqual(issue["state"], "closed")
        self.assertIn(f"green again: {RUN_URL}", issue["texts"][1])
        self.run_night(proofs="failure")
        self.assertEqual([issue["state"] for issue in self.issues()], ["closed", "open"])

    def test_a_green_run_without_an_issue_writes_nothing(self) -> None:
        self.run_night(proofs="success")
        self.assertEqual(self.issues(), [])

    def test_an_issue_of_somebody_else_with_the_title_stays_untouched(self) -> None:
        foreign = {"number": 1, "title": TITLE, "state": "open", "app": "", "texts": []}
        self.state.write_text(json.dumps([foreign]))
        self.run_night(proofs="success")
        self.run_night(proofs="failure")
        self.assertEqual(self.issues()[0], foreign)
        self.assertEqual(len(self.issues()), 2)

    def test_a_job_with_its_own_issue_opens_no_second_one(self) -> None:
        self.run_night(*OWN_ISSUE, fuzz="failure", targets="success", report_crash="success")
        self.assertEqual(self.issues(), [])

    def test_a_job_with_its_own_issue_keeps_the_open_issue_open(self) -> None:
        self.run_night(*OWN_ISSUE, proofs="failure", fuzz="success", report_crash="skipped")
        self.run_night(*OWN_ISSUE, proofs="success", fuzz="failure", report_crash="success")
        issue = self.only_issue()
        self.assertEqual(issue["state"], "open")
        self.assertIn("- `fuzz`: failure, has its own issue", issue["texts"][1])

    def test_a_job_whose_own_issue_was_not_written_opens_the_issue(self) -> None:
        for reporter in ("failure", "skipped"):
            with self.subTest(reporter=reporter):
                self.state.write_text("[]")
                self.run_night(*OWN_ISSUE, fuzz="cancelled", report_crash=reporter)
                self.assertIn("- `fuzz`: cancelled", self.only_issue()["texts"][0])

    def test_a_failing_gh_fails_the_job(self) -> None:
        self.fake_gh("#!/bin/sh\nexit 4\n")
        self.run_night(proofs="failure", code=1)


if __name__ == "__main__":
    unittest.main()
