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
from pathlib import Path
import subprocess

from process_runner import run_process

TITLE = "The nightly run is red"
CRASH_TITLE = "Nightly fuzzing found a crash"
BOT_AUTHORS = ("app/github-actions", "github-actions[bot]")
PASSING = ("success", "skipped")


def gh(*arguments: str) -> str:
    command = ["gh", *arguments]
    return run_process(command, check=True, stdout=subprocess.PIPE, text=True).stdout


def open_issue(title: str = TITLE) -> str | None:
    listed = gh(
        "issue",
        "list",
        "--state",
        "open",
        "--search",
        f'"{title}" in:title',
        "--limit",
        "100",
        "--json",
        "number,title,author",
    )
    matches = [
        issue
        for issue in json.loads(listed)
        if issue["title"] == title
        and (issue.get("author") or {}).get("login") in BOT_AUTHORS
    ]
    if not matches:
        return None
    oldest = min(matches, key=lambda issue: int(issue["number"]))
    return str(oldest["number"])


def crash_artifacts(repo: str, run_id: str, prefix: str) -> list[str]:
    raw = gh(
        "api",
        f"repos/{repo}/actions/runs/{run_id}/artifacts",
        "--paginate",
        "--jq",
        ".artifacts[].name",
    )
    return sorted(line.strip() for line in raw.splitlines() if line.strip().startswith(prefix))


def report_crash(
    repo: str, run_id: str, prefix: str, run_url: str, github_output: str | None
) -> None:
    artifacts = crash_artifacts(repo, run_id, prefix)
    if artifacts:
        names = ", ".join(artifacts)
        body = f"Run: {run_url}. Crash inputs are in the {names} artifacts of that run."
        issue = open_issue(CRASH_TITLE)
        if issue:
            gh("issue", "comment", issue, "--body", body)
        else:
            gh("issue", "create", "--title", CRASH_TITLE, "--body", body)
        reported = "true"
    else:
        reported = "false"
    if github_output:
        with Path(github_output).open("a", encoding="utf-8") as handle:
            handle.write(f"reported={reported}\n")


def jobs_with_own_issue(values: list[str], needs: dict[str, dict]) -> set[str]:
    covered: set[str] = set()
    for value in values:
        jobs, _, reporter = value.partition("=")
        need = needs[reporter]
        outputs = need.get("outputs") or {}
        if need["result"] == "success" and outputs.get("reported", "true") == "true":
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
    parser.add_argument("--crash-artifact-prefix", default=None, metavar="PREFIX")
    arguments = parser.parse_args()
    if arguments.crash_artifact_prefix:
        report_crash(
            os.environ["GH_REPO"],
            os.environ["RUN_ID"],
            arguments.crash_artifact_prefix,
            os.environ["RUN_URL"],
            os.environ.get("GITHUB_OUTPUT"),
        )
        return
    needs = json.loads(os.environ["NEEDS"])
    results = {job: need["result"] for job, need in needs.items()}
    failed = {job: result for job, result in results.items() if result not in PASSING}
    report(failed, jobs_with_own_issue(arguments.own_issue, needs), os.environ["RUN_URL"])


if __name__ == "__main__":
    main()
