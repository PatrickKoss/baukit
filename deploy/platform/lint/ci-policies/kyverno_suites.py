"""Run kyverno test suites and fail a suite that never expects a fail.

The Kyverno CLI accepts an expected `skip` for a resource the policy never matched, so a suite
whose rows are all pass or skip can stay green while its policy matches nothing. Each suite must
therefore expect at least one fail, and so must every validating policy it tests. The CLI also
passes an expected `pass` or `fail` for a resource of a known kind that the policy never matched,
marked `Excluded`. Only an expected `skip` may be excluded. A policy that writes objects has no
verdict to fail. A mutating one must instead compare a patched object.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from pathlib import Path

import chart_contents
import run_ci_policies

helm_yaml = chart_contents.helm_yaml
Runner = run_ci_policies.Runner
TEST_FILE = "kyverno-test.yaml"


@dataclass
class Expectations:
    counts: Counter = field(default_factory=Counter)
    fails_by_policy: dict[str, int] = field(default_factory=lambda: defaultdict(int))
    writes_compared: set[str] = field(default_factory=set)
    skips: set[tuple[str, str]] = field(default_factory=set)

    def add(self, row: dict) -> None:
        policy = str(row.get("policy", "?"))
        outcome = str(row.get("result", "?"))
        rows = len(row.get("resources") or []) or 1
        self.counts[outcome] += rows
        self.fails_by_policy.setdefault(policy, 0)
        if outcome == "fail":
            self.fails_by_policy[policy] += rows
        if outcome == "skip":
            self.skips.update((policy, base_name(name)) for name in row.get("resources") or [])
        if row.get("isGeneratingPolicy") or (
            row.get("isMutatingPolicy") and row.get("patchedResources") and outcome == "pass"
        ):
            self.writes_compared.add(policy)

    def problems(self, suite: Path) -> list[str]:
        if self.counts["fail"] == 0:
            return [f"{suite}: no test row expects a fail, so a policy that matches nothing passes"]
        return [
            f"{suite}: policy {policy} has no test row that expects a fail"
            for policy, fails in sorted(self.fails_by_policy.items())
            if fails == 0 and policy not in self.writes_compared
        ]


def base_name(resource: object) -> str:
    return str(resource).rpartition("/")[2]


def unmatched(rows: list[dict], skips: set[tuple[str, str]]) -> list[str]:
    """Resources a test expects a verdict on although the policy never evaluated them."""
    reasons: dict[tuple[str, str], set[str]] = defaultdict(set)
    for row in rows:
        reasons[str(row.get("POLICY")), str(row.get("RESOURCE"))].add(str(row.get("REASON")))
    return [
        f"{policy} never matched {resource}, which expects a pass or fail"
        for (policy, resource), found in sorted(reasons.items())
        if found == {"Excluded"} and (policy, base_name(resource)) not in skips
    ]


def expectations(suite: Path) -> Expectations:
    files = sorted(suite.rglob(TEST_FILE))
    tests = helm_yaml.parse_documents([path.read_text() for path in files])
    found = Expectations()
    for test in tests:
        for row in test.get("results") or []:
            found.add(row)
    return found


def parse_results(output: str) -> list[dict] | None:
    """Collect the JSON array kyverno test prints after each test's progress lines."""
    decoder = json.JSONDecoder()
    rows: list[dict] | None = None
    start = output.find("\n[")
    while start >= 0:
        try:
            table = decoder.raw_decode(output[start + 1 :])[0]
        except json.JSONDecodeError:
            return None
        if not isinstance(table, list):
            return None
        rows = (rows or []) + [row for row in table if isinstance(row, dict)]
        start = output.find("\n[", start + 1)
    return rows


def check_suite(suite: Path, run: Runner) -> list[str]:
    code, output = run(
        [
            "kyverno",
            "test",
            str(suite),
            "--require-tests",
            "--detailed-results",
            "--output-format",
            "json",
        ]
    )
    problems = []
    rows = parse_results(output)
    if code != 0 or rows is None:
        problems.append(f"{suite}: kyverno test exited {code}:\n{output.strip()}")
    failed = [row for row in rows or [] if row.get("RESULT") != "Pass"]
    problems += [
        f"{suite}: {row.get('POLICY')} {row.get('RESOURCE')}: {row.get('Message')}"
        for row in failed
    ]
    found = expectations(suite)
    problems += [f"{suite}: {problem}" for problem in unmatched(rows or [], found.skips)]
    problems += found.problems(suite)
    if counts := os.environ.get("BAUKIT_GATE_COUNTS"):
        with Path(counts).open("a", encoding="utf-8") as output:
            output.write(f"checked {len(rows or [])} policy test results\n")
    print(
        f"{suite}: {len(rows or [])} results checked, expected "
        f"pass {found.counts['pass']}, fail {found.counts['fail']}, skip {found.counts['skip']}"
    )
    return problems


def main(argv: list[str] | None = None, run: Runner = run_ci_policies.run_command) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suites", type=Path, nargs="+")
    args = parser.parse_args(argv)
    problems = [problem for suite in args.suites for problem in check_suite(suite, run)]
    for problem in problems:
        print(f"ERROR: {problem}", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    raise SystemExit(main())
