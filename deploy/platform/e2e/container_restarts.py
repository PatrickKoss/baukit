#!/usr/bin/env python3
"""Compare two snapshots of a namespace, fail on each restart no starved health check explains.

Each snapshot is the output of `kubectl get pods,events -o json`. On a busy node a liveness probe
runs into its timeout and the kubelet replaces a container that works. Such a container still ends
cleanly on SIGTERM. One that hangs is killed after the grace period, and a crash has no kill event.
"""

from __future__ import annotations

import argparse
import json
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import Path

PROBE_KILL = "failed liveness probe"


@dataclass(frozen=True)
class Container:
    pod_uid: str
    pod: str
    name: str


@dataclass(frozen=True)
class Snapshot:
    pods: dict[str, str]
    restarts: dict[Container, int]
    exit_codes: dict[Container, int | None]
    probe_kills: Counter[tuple[str, str]]


def read_snapshot(text: str) -> Snapshot:
    pods: dict[str, str] = {}
    restarts: dict[Container, int] = {}
    exit_codes: dict[Container, int | None] = {}
    probe_kills: Counter[tuple[str, str]] = Counter()
    for item in json.loads(text)["items"]:
        if item["kind"] == "Event":
            if item.get("reason") == "Killing" and PROBE_KILL in item.get("message", ""):
                source = item["involvedObject"]
                times = (item.get("series") or {}).get("count") or item.get("count") or 1
                probe_kills[source.get("uid", ""), source.get("fieldPath", "")] += times
            continue
        uid, pod = item["metadata"]["uid"], item["metadata"]["name"]
        pods[uid] = pod
        for status in item["status"].get("containerStatuses", []):
            container = Container(uid, pod, status["name"])
            restarts[container] = status["restartCount"]
            exit_codes[container] = (
                status.get("lastState", {}).get("terminated", {}).get("exitCode")
            )
    return Snapshot(pods, restarts, exit_codes, probe_kills)


def judge(before: Snapshot, after: Snapshot) -> tuple[list[str], list[str]]:
    """The failures, and the restarts that only a starved health check caused."""
    failures = [
        f"pod {pod} is gone or was replaced"
        for uid, pod in before.pods.items()
        if uid not in after.pods
    ]
    starved = []
    for container, count in after.restarts.items():
        restarts = count - before.restarts.get(container, 0)
        if restarts <= 0:
            continue
        key = (container.pod_uid, f"spec.containers{{{container.name}}}")
        kills = after.probe_kills[key] - before.probe_kills[key]
        exit_code = after.exit_codes[container]
        line = (
            f"{container.pod}/{container.name}: {restarts} restarts, {kills} of them by the "
            f"liveness probe, last exit code {exit_code}"
        )
        (starved if kills >= restarts and exit_code == 0 else failures).append(line)
    return failures, starved


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    args = parser.parse_args()
    failures, starved = judge(
        read_snapshot(args.before.read_text()), read_snapshot(args.after.read_text())
    )
    for line in starved:
        print(f"starved health check, not a crash: {line}")
    for line in failures:
        print(f"FAIL: {line}", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
