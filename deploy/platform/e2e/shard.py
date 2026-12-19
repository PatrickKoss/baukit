#!/usr/bin/env python3
"""Deterministic longest-first balanced partitioning of Chainsaw E2E suites."""

from __future__ import annotations

import argparse
import sys
from collections.abc import Mapping, Sequence
from pathlib import Path

DEFAULT_WEIGHT_SECONDS = 60

# Post-optimization duration weights (seconds) so heavy suites spread evenly across shards.
SUITE_WEIGHTS_SECONDS: dict[str, int] = {
    "canary": 360,
    "redis-tls": 310,
    "node-drain": 260,
    "postgres-failover": 250,
    "backup-restore": 240,
    "restore-test-cronjob": 210,
    "api-disruption": 180,
    "tenant-postgres": 170,
    "database-certificate": 160,
    "keycloak-client-assertion": 150,
    "database-rotation": 130,
    "netpol": 120,
    "falco-audit": 110,
    "falco": 100,
    "flux-tenancy": 95,
    "redis-ha": 90,
    "secret-reload": 80,
    "alert-pipeline": 75,
    "traefik-edge": 70,
    "ingress": 65,
    "keycloak": 60,
    "observe-access": 55,
    "traefik-route-budgets": 50,
    "tenant-policies": 45,
    "admission": 40,
    "flags": 35,
    "k3s-hardening": 30,
    "smoke": 25,
}


def parse_shard(spec: str) -> tuple[int, int]:
    index_str, sep, total_str = spec.partition("/")
    if not sep or "/" in total_str or not index_str.isdigit() or not total_str.isdigit():
        raise ValueError(f"invalid --shard {spec!r}: expected K/N with 1 <= K <= N")
    index, total = int(index_str), int(total_str)
    if total < 1 or index < 1 or index > total:
        raise ValueError(f"invalid --shard {spec!r}: expected 1 <= K <= N")
    return index, total


def discover_suites(tests_dir: Path) -> list[Path]:
    return sorted(
        path.parent.resolve() for path in tests_dir.glob("*/chainsaw-test.yaml") if path.is_file()
    )


def partition(
    suites: Sequence[Path],
    shard_count: int,
    weights: Mapping[str, int] = SUITE_WEIGHTS_SECONDS,
) -> list[list[Path]]:
    if shard_count < 1:
        raise ValueError(f"shard_count must be >= 1, got {shard_count}")
    ordered = sorted(
        suites,
        key=lambda path: (-weights.get(path.name, DEFAULT_WEIGHT_SECONDS), path.name),
    )
    loads = [0] * shard_count
    buckets: list[list[Path]] = [[] for _ in range(shard_count)]
    for suite in ordered:
        target = min(range(shard_count), key=lambda idx: (loads[idx], len(buckets[idx]), idx))
        buckets[target].append(suite)
        loads[target] += weights.get(suite.name, DEFAULT_WEIGHT_SECONDS)
    return [sorted(bucket, key=lambda path: path.name) for bucket in buckets]


def select_shard(
    suites: Sequence[Path],
    index: int,
    total: int,
    weights: Mapping[str, int] = SUITE_WEIGHTS_SECONDS,
) -> list[Path]:
    if total < 1 or index < 1 or index > total:
        raise ValueError(f"invalid shard {index}/{total}")
    return partition(suites, total, weights)[index - 1]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tests-dir", type=Path, required=True)
    parser.add_argument("--shard", required=True)
    args = parser.parse_args(argv)
    try:
        index, total = parse_shard(args.shard)
    except ValueError as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 2
    suites = discover_suites(args.tests_dir)
    if not suites:
        print(f"ERROR: no chainsaw suites found under {args.tests_dir}", file=sys.stderr)
        return 2
    for suite in select_shard(suites, index, total):
        print(suite)
    return 0


if __name__ == "__main__":
    sys.exit(main())
