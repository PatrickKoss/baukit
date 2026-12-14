#!/usr/bin/env python3
"""Keep one GitHub issue about red nightly runs: nightly-issue.py [--own-issue JOBS=REPORTER]

NEEDS holds the `needs` context of the workflow as JSON, RUN_URL the link to the run. A red run
opens the issue or comments on the open one, and a green run closes it. A skipped job is not red.
--own-issue names comma-separated jobs whose failure the job REPORTER files in an issue of its own.
They open no second issue when REPORTER succeeded.
"""

import argparse
import json
import os
import subprocess

from process_runner import run_process

TITLE = "The nightly run is red"
PASSING = ("success", "skipped")


def gh(*arguments: str) -> str:
    command = ["gh", *arguments]
    return run_process(command, check=True, stdout=subprocess.PIPE, text=True).stdout


def open_issue() -> str | None:
    listed = gh(
        *("issue", "list", "--state", "open", "--app", "github-actions"),
        *("--limit", "100", "--json", "number,title"),
    )
    return next(
        (str(issue["number"]) for issue in json.loads(listed) if issue["title"] == TITLE), None
    )


def jobs_with_own_issue(values: list[str], results: dict[str, str]) -> set[str]:
    covered: set[str] = set()
    for value in values:
        jobs, _, reporter = value.partition("=")
        if results[reporter] == "success":
            covered.update(jobs.split(","))
    return covered


def report(failed: dict[str, str], own_issue: set[str], run_url: str) -> None:
    issue = open_issue()
    if not failed:
        if issue:
            gh("issue", "close", issue, "--comment", f"The nightly run is green again: {run_url}")
        return
    if issue is None and own_issue.issuperset(failed):
        return
    lines = [
        f"- `{job}`: {result}" + (", has its own issue" if job in own_issue else "")
        for job, result in failed.items()
    ]
    body = "\n".join([f"These jobs did not pass in {run_url}:", "", *lines])
    if issue:
        gh("issue", "comment", issue, "--body", body)
    else:
        gh("issue", "create", "--title", TITLE, "--body", body)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--own-issue", action="append", default=[], metavar="JOBS=REPORTER")
    arguments = parser.parse_args()
    results = {job: need["result"] for job, need in json.loads(os.environ["NEEDS"]).items()}
    failed = {job: result for job, result in results.items() if result not in PASSING}
    report(failed, jobs_with_own_issue(arguments.own_issue, results), os.environ["RUN_URL"])


if __name__ == "__main__":
    main()
