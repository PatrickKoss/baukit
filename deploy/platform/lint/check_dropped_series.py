#!/usr/bin/env python3
"""Fail when a rule, alert, dashboard or runbook reads a series that a scrape config drops.

The platform drops whole series by name with metricRelabelings entries whose only source label is
__name__ and whose action is drop. Every metric name in the rendered charts and the repository's
rule, dashboard, template and runbook files is matched against those regexes, so a later query
cannot read a series Prometheus never stores and go blank.

A drop that only the kubelet monitor carries removes copies of series that the apiserver job stores.
There only a read counts whose job matcher takes the kubelet and leaves the apiserver out.
"""

from __future__ import annotations

import argparse
import re
import sys
from collections.abc import Iterable, Iterator
from pathlib import Path

import helm_yaml

REPO_ROOT = Path(__file__).resolve().parents[3]
DROP_SOURCES = (
    "deploy/platform/observability-stack/kube-prometheus-stack.yaml",
    "deploy/platform/kyverno-monitoring/monitoring-values.yaml",
)
READER_ROOTS = ("deploy", "templates", "docs")
READER_SUFFIXES = {".yaml", ".yml", ".json", ".md", ".libsonnet", ".jsonnet", ".tpl", ".hcl"}
SKIPPED_DIRS = {".helm-cache", "node_modules", ".tools", "target"}
RELABEL_KEYS = {"metricRelabelings", "cAdvisorMetricRelabelings"}
EMBEDDED_VALUES_KEY = "values.yaml"
METRIC_TOKEN = re.compile(r"[a-zA-Z_:][a-zA-Z0-9_:]*")
KUBELET_VALUES_KEY = "kubelet"
KUBELET_JOB = "kubelet"
APISERVER_JOB = "apiserver"
SELECTION = re.compile(r'([a-zA-Z_:][a-zA-Z0-9_:]*)\{((?:[^{}"]|"[^"]*")*)\}')
JOB_MATCHER = re.compile(r'\bjob\s*(=~|!~|!=|=)\s*"([^"]*)"')
ESCAPED_QUOTE = re.compile(r'\\+"')
RELABEL_REGEX_LINE = re.compile(r"^\s*(- )?regex:.*$", re.MULTILINE)


def relabel_lists(node: object, skipped_key: str | None = None) -> Iterator[list]:
    if isinstance(node, dict):
        for key, value in node.items():
            if key == skipped_key:
                continue
            if key in RELABEL_KEYS and isinstance(value, list):
                yield value
            else:
                yield from relabel_lists(value, skipped_key)
    elif isinstance(node, list):
        for item in node:
            yield from relabel_lists(item, skipped_key)


def embedded_values(node: object) -> Iterator[str]:
    if isinstance(node, dict):
        for key, value in node.items():
            if key == EMBEDDED_VALUES_KEY and isinstance(value, str):
                yield value
            else:
                yield from embedded_values(value)
    elif isinstance(node, list):
        for item in node:
            yield from embedded_values(item)


def kubelet_values(node: object) -> Iterator[object]:
    if isinstance(node, dict):
        for key, value in node.items():
            if key == KUBELET_VALUES_KEY:
                yield value
            else:
                yield from kubelet_values(value)
    elif isinstance(node, list):
        for item in node:
            yield from kubelet_values(item)


def name_drops(lists: Iterable[list]) -> list[str]:
    """Return the regexes of the drop entries that remove whole series by name."""
    regexes = []
    for entries in lists:
        for entry in entries:
            if not isinstance(entry, dict):
                continue
            by_name = entry.get("sourceLabels") == ["__name__"]
            if entry.get("action") == "drop" and by_name and entry.get("regex"):
                regexes.append(entry["regex"])
    return regexes


def drops_from_sources(sources: Iterable[Path]) -> tuple[list[str], list[str]]:
    """Return the regexes of every other monitor, then those that only the kubelet monitor has."""
    documents = []
    for source in sources:
        documents.extend(helm_yaml.parse_documents(helm_yaml.split_documents(source.read_text())))
    embedded = [text for document in documents for text in embedded_values(document)]
    documents.extend(helm_yaml.parse_documents(embedded))
    everywhere = name_drops(relabel_lists(documents, KUBELET_VALUES_KEY))
    kubelet = name_drops(relabel_lists(list(kubelet_values(documents))))
    return everywhere, [regex for regex in kubelet if regex not in everywhere]


def selects_job(selector: str, job: str) -> bool:
    for operator, value in JOB_MATCHER.findall(selector):
        equal = bool(re.fullmatch(value, job)) if "~" in operator else value == job
        if equal == operator.startswith("!"):
            return False
    return True


def kubelet_only_reads(text: str) -> set[str]:
    return {
        name
        for name, selector in SELECTION.findall(ESCAPED_QUOTE.sub('"', text))
        if selects_job(selector, KUBELET_JOB) and not selects_job(selector, APISERVER_JOB)
    }


def reader_files(roots: Iterable[Path], excluded: set[Path]) -> Iterator[Path]:
    for root in roots:
        for path in sorted(root.rglob("*")):
            if SKIPPED_DIRS.intersection(path.parts) or path in excluded:
                continue
            if path.is_file() and path.suffix in READER_SUFFIXES:
                yield path


def find_reads(everywhere: list[str], kubelet: list[str], files: Iterable[Path]) -> list[str]:
    problems = []
    for path in files:
        text = RELABEL_REGEX_LINE.sub("", path.read_text(errors="replace"))
        reads = [
            (everywhere, set(METRIC_TOKEN.findall(text))),
            (kubelet, kubelet_only_reads(text)),
        ]
        for regexes, tokens in reads:
            for token in sorted(tokens):
                matched = [regex for regex in regexes if re.fullmatch(regex, token)]
                if matched:
                    problems.append(
                        f"{path} reads {token}, which the scrape drop {matched[0]} removes"
                    )
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--rendered", type=Path, required=True)
    parser.add_argument("--repo-root", type=Path, default=REPO_ROOT)
    args = parser.parse_args(argv)
    sources = [args.repo_root / source for source in DROP_SOURCES]
    try:
        everywhere, kubelet = drops_from_sources(sources)
    except (helm_yaml.YamlError, OSError) as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    if not everywhere:
        sources = ", ".join(DROP_SOURCES)
        print(f"ERROR: no metricRelabelings drops by __name__ in {sources}", file=sys.stderr)
        return 1
    roots = [args.rendered, *(args.repo_root / root for root in READER_ROOTS)]
    problems = find_reads(everywhere, kubelet, reader_files(roots, set(sources)))
    for problem in problems:
        print(f"ERROR: {problem}", file=sys.stderr)
    if not problems:
        count = len(everywhere) + len(kubelet)
        print(f"dropped series: no reader of the {count} dropped series patterns")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
