#!/usr/bin/env python3
"""Fail when a collector that samples at the tail can run as more than one pod.

Tail sampling decides over the spans one process holds, so two pods split a trace and each decides
over a part. Every workload in a render that mounts a ConfigMap with a tail_sampling processor must
be a Deployment with one replica and the Recreate strategy, and no autoscaler may target it.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

import helm_yaml

WORKLOAD_KINDS = {"Deployment", "StatefulSet", "DaemonSet"}
AUTOSCALER_KINDS = {"HorizontalPodAutoscaler", "ScaledObject"}
TAIL_SAMPLING = re.compile(r"^\s*tail_sampling(?:/[^\s:]+)?:", re.MULTILINE)


def key(obj: dict) -> tuple[str, str]:
    metadata = obj.get("metadata") or {}
    return metadata.get("namespace") or "default", metadata.get("name") or ""


def sampling_configs(objects: list[dict]) -> set[tuple[str, str]]:
    return {
        key(obj)
        for obj in objects
        if obj.get("kind") == "ConfigMap"
        and any(TAIL_SAMPLING.search(text) for text in (obj.get("data") or {}).values())
    }


def mounted_configs(workload: dict) -> set[tuple[str, str]]:
    namespace, _ = key(workload)
    pod = workload["spec"]["template"].get("spec") or {}
    volumes = pod.get("volumes") or []
    sources = [volume.get("configMap") or {} for volume in volumes]
    for volume in volumes:
        projected = (volume.get("projected") or {}).get("sources") or []
        sources += [source.get("configMap") or {} for source in projected]
    return {(namespace, source["name"]) for source in sources if "name" in source}


def samplers(objects: list[dict]) -> list[dict]:
    configs = sampling_configs(objects)
    return [
        obj
        for obj in objects
        if obj.get("kind") in WORKLOAD_KINDS and mounted_configs(obj) & configs
    ]


def workload_problems(workload: dict) -> list[str]:
    spec = workload["spec"]
    if workload["kind"] != "Deployment":
        return [f"is a {workload['kind']}, which can run several pods at once"]
    problems = []
    replicas = spec.get("replicas", 1)
    if replicas != 1:
        problems.append(f"has {replicas} replicas")
    strategy = (spec.get("strategy") or {}).get("type", "RollingUpdate")
    if strategy != "Recreate":
        problems.append(f"has strategy {strategy}, which runs two pods during a rollout")
    return problems


def autoscaler_problems(workload: dict, objects: list[dict]) -> list[str]:
    namespace, name = key(workload)
    problems = []
    for obj in objects:
        if obj.get("kind") not in AUTOSCALER_KINDS or key(obj)[0] != namespace:
            continue
        target = (obj.get("spec") or {}).get("scaleTargetRef") or {}
        if target.get("name") == name and target.get("kind", "Deployment") == workload["kind"]:
            problems.append(f"is the target of {obj['kind']} {key(obj)[1]}")
    return problems


def check(objects: list[dict]) -> tuple[list[str], int]:
    found = samplers(objects)
    problems = [
        f"{'/'.join(key(workload))} samples at the tail and {problem}"
        for workload in found
        for problem in workload_problems(workload) + autoscaler_problems(workload, objects)
    ]
    return problems, len(found)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--rendered", type=Path, required=True)
    args = parser.parse_args(argv)
    checked = 0
    failed = False
    for path in sorted(args.rendered.glob("*.yaml")):
        documents = helm_yaml.parse_documents(helm_yaml.split_documents(path.read_text()))
        problems, count = check(documents)
        checked += count
        for problem in problems:
            failed = True
            print(f"ERROR: {path.name}: {problem}", file=sys.stderr)
    if checked == 0:
        print("ERROR: no collector with tail_sampling in the rendered files", file=sys.stderr)
        return 1
    print(f"collector replicas: {checked} renders of a tail-sampling collector checked")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
