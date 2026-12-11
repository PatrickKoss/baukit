#!/usr/bin/env python3
"""Fail when a rule, alert, dashboard or runbook reads a series that a scrape config drops.

The platform drops whole series by name with metricRelabelings entries whose only source label is
__name__ and whose action is drop. Every metric name in the rendered charts and the repository's
rule, dashboard, template and runbook files is matched against those regexes, so a later query
cannot read a series Prometheus never stores and go blank.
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
RELABEL_REGEX_LINE = re.compile(r"^\s*(- )?regex:.*$", re.MULTILINE)


def relabel_lists(node: object) -> Iterator[list]:
    if isinstance(node, dict):
        for key, value in node.items():
            if key in RELABEL_KEYS and isinstance(value, list):
                yield value
            else:
                yield from relabel_lists(value)
    elif isinstance(node, list):
        for item in node:
            yield from relabel_lists(item)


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


def name_drops(documents: Iterable[dict]) -> list[str]:
    """Return the regexes of the drop entries that remove whole series by name."""
    regexes = []
    for document in documents:
        for entries in relabel_lists(document):
            for entry in entries:
                if not isinstance(entry, dict):
                    continue
                by_name = entry.get("sourceLabels") == ["__name__"]
                if entry.get("action") == "drop" and by_name and entry.get("regex"):
                    regexes.append(entry["regex"])
    return regexes


def drops_from_sources(sources: Iterable[Path]) -> list[str]:
    documents = []
    for source in sources:
        documents.extend(helm_yaml.parse_documents(helm_yaml.split_documents(source.read_text())))
    embedded = [text for document in documents for text in embedded_values(document)]
    documents.extend(helm_yaml.parse_documents(embedded))
    return name_drops(documents)


def reader_files(roots: Iterable[Path], excluded: set[Path]) -> Iterator[Path]:
    for root in roots:
        for path in sorted(root.rglob("*")):
            if SKIPPED_DIRS.intersection(path.parts) or path in excluded:
                continue
            if path.is_file() and path.suffix in READER_SUFFIXES:
                yield path


def find_reads(regexes: list[str], files: Iterable[Path]) -> list[str]:
    patterns = [re.compile(regex) for regex in regexes]
    problems = []
    for path in files:
        text = RELABEL_REGEX_LINE.sub("", path.read_text(errors="replace"))
        tokens = set(METRIC_TOKEN.findall(text))
        for token in sorted(tokens):
            matched = [pattern.pattern for pattern in patterns if pattern.fullmatch(token)]
            if matched:
                problems.append(f"{path} reads {token}, which the scrape drop {matched[0]} removes")
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--rendered", type=Path, required=True)
    parser.add_argument("--repo-root", type=Path, default=REPO_ROOT)
    args = parser.parse_args(argv)
    sources = [args.repo_root / source for source in DROP_SOURCES]
    try:
        regexes = drops_from_sources(sources)
    except (helm_yaml.YamlError, OSError) as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    if not regexes:
        sources = ", ".join(DROP_SOURCES)
        print(f"ERROR: no metricRelabelings drops by __name__ in {sources}", file=sys.stderr)
        return 1
    roots = [args.rendered, *(args.repo_root / root for root in READER_ROOTS)]
    problems = find_reads(regexes, reader_files(roots, set(sources)))
    for problem in problems:
        print(f"ERROR: {problem}", file=sys.stderr)
    if not problems:
        print(f"dropped series: no reader of the {len(regexes)} dropped series patterns")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
