#!/usr/bin/env python3
"""Fail when a collector runs the alpha service_graph connector in a version nobody read it against.

An alpha connector may rename its metric, labels or settings in any release, and the platform map
would lose its observed calls without an error. After an image bump, read the connector's changelog
and README of the new version, run deploy/platform/e2e/service_graph.py, then set READ_AGAINST.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

import check_collector_replicas as collectors
import helm_yaml

READ_AGAINST = "0.167.0"
CONNECTOR = re.compile(r"^\s*service_?graph(?:/[^\s:]+)?:", re.MULTILINE)
CONFIG_ARGUMENT = re.compile(r"^--config=(?:file:)?.*/([^/]+)$")
IMAGE_TAG = re.compile(r"^[^@]*:([^:/@]+)(?:@|$)")


def config_files(container: dict) -> set[str]:
    arguments = (container.get("command") or []) + (container.get("args") or [])
    matches = (CONFIG_ARGUMENT.match(argument) for argument in arguments)
    return {match[1] for match in matches if match}


def runs_connector(workload: dict, container: dict, objects: list[dict]) -> bool:
    mounted = collectors.mounted_configs(workload)
    files = config_files(container)
    return any(
        name in files and CONNECTOR.search(text)
        for obj in objects
        if obj.get("kind") == "ConfigMap" and collectors.key(obj) in mounted
        for name, text in (obj.get("data") or {}).items()
    )


def check(objects: list[dict]) -> tuple[list[str], int]:
    problems = []
    checked = 0
    for workload in objects:
        if workload.get("kind") not in collectors.WORKLOAD_KINDS:
            continue
        for container in workload["spec"]["template"]["spec"]["containers"]:
            if not runs_connector(workload, container, objects):
                continue
            checked += 1
            tag = IMAGE_TAG.match(container["image"])
            version = tag[1] if tag else "without a tag"
            if version != READ_AGAINST:
                problems.append(
                    f"{'/'.join(collectors.key(workload))} runs service_graph in collector "
                    f"{version}, and it was read against {READ_AGAINST}. Read the connector's "
                    "changelog, run deploy/platform/e2e/service_graph.py, then set READ_AGAINST "
                    "in deploy/platform/lint/check_service_graph.py"
                )
    return problems, checked


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--rendered", type=Path, required=True)
    args = parser.parse_args(argv)
    checked = 0
    failed = False
    for path in sorted(args.rendered.glob("*.yaml")):
        problems, count = check(
            helm_yaml.parse_documents(helm_yaml.split_documents(path.read_text()))
        )
        checked += count
        for problem in problems:
            failed = True
            print(f"ERROR: {path.name}: {problem}", file=sys.stderr)
    if checked == 0:
        print("ERROR: no collector with service_graph in the rendered files", file=sys.stderr)
        return 1
    print(f"service graph: {checked} renders checked against collector {READ_AGAINST}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
