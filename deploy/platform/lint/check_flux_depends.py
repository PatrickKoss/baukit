#!/usr/bin/env python3
"""Fail when a dependsOn of a Flux Kustomization or HelmRelease can never become ready.

Flux waits without an error for a dependency that does not exist, and for a cycle, so both show
only on a live cluster. All files of one call describe one cluster. An entry without a namespace
names an object in the dependent's own namespace.
https://fluxcd.io/flux/components/kustomize/kustomizations/#dependencies
"""

from __future__ import annotations

import argparse
import sys
from collections.abc import Iterable
from pathlib import Path
from typing import NamedTuple

import helm_yaml

FLUX_GROUPS = {
    "Kustomization": "kustomize.toolkit.fluxcd.io/",
    "HelmRelease": "helm.toolkit.fluxcd.io/",
}


class FluxObject(NamedTuple):
    kind: str
    namespace: str
    name: str

    def __str__(self) -> str:
        return f"{self.kind} {self.namespace}/{self.name}"


Graph = dict[FluxObject, list[FluxObject]]


def load(paths: Iterable[Path]) -> list[dict]:
    return [
        document
        for path in paths
        for document in helm_yaml.parse_documents(helm_yaml.split_documents(path.read_text()))
        if document
    ]


def dependency_graph(documents: Iterable[dict]) -> Graph:
    graph: Graph = {}
    for document in documents:
        kind = str(document.get("kind"))
        group = FLUX_GROUPS.get(kind)
        if group is None or not str(document.get("apiVersion", "")).startswith(group):
            continue
        metadata = document.get("metadata") or {}
        namespace = str(metadata.get("namespace", ""))
        dependent = FluxObject(kind, namespace, str(metadata.get("name", "")))
        graph[dependent] = [
            FluxObject(kind, str(entry.get("namespace", namespace)), str(entry.get("name", "")))
            for entry in (document.get("spec") or {}).get("dependsOn") or []
        ]
    return graph


def missing_targets(graph: Graph) -> list[str]:
    return [
        f"{dependent} depends on {target}, which nothing declares"
        for dependent, targets in sorted(graph.items())
        for target in targets
        if target not in graph
    ]


def cycles(graph: Graph) -> list[str]:
    finished: set[FluxObject] = set()
    found: list[str] = []

    def visit(current: FluxObject, path: list[FluxObject]) -> None:
        if current in path:
            loop = [*path[path.index(current) :], current]
            found.append("dependsOn cycle: " + " -> ".join(map(str, loop)))
            return
        if current in finished:
            return
        for target in graph.get(current, []):
            visit(target, [*path, current])
        finished.add(current)

    for start in sorted(graph):
        visit(start, [])
    return found


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rendered", nargs="+", type=Path, help="rendered objects of one cluster")
    args = parser.parse_args(argv)
    graph = dependency_graph(load(args.rendered))
    problems = missing_targets(graph) + cycles(graph)
    for problem in problems:
        print(f"ERROR: {args.rendered[0]}: {problem}", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
