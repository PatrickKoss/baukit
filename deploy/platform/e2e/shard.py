#!/usr/bin/env python3
"""Deterministic longest-first balanced partitioning of Chainsaw E2E suites."""

from __future__ import annotations

import argparse
import sys
from collections.abc import Mapping, Sequence
from pathlib import Path

DEFAULT_WEIGHT_SECONDS = 60

SUITE_WEIGHTS_SECONDS: dict[str, int] = {
    "canary-promote": 365,
    "redis-tls": 327,
    "tenant-postgres": 321,
    "canary-rollback": 311,
    "flux-tenancy": 264,
    "restore-test-cronjob": 253,
    "backup-restore": 219,
    "database-roles": 180,
    "netpol": 160,
    "api-disruption": 152,
    "database-certificate": 151,
    "keycloak-client-assertion": 138,
    "database-rotation": 130,
    "stop-sequence": 125,
    "traefik-route-budgets": 120,
    "tenant-policies": 109,
    "traefik-edge": 109,
    "node-drain": 87,
    "postgres-failover": 69,
    "redis-ha": 62,
    "ingress": 60,
    "falco": 58,
    "secret-reload": 58,
    "admission": 55,
    "flags": 42,
    "smoke": 34,
    "alert-pipeline": 25,
    "falco-audit": 19,
    "k3s-hardening": 15,
    "observe-access": 15,
    "keycloak": 10,
}

FULL_PLATFORM_SUITES: frozenset[str] = frozenset({"smoke", "netpol"})

PRUNABLE_COMPONENTS: dict[str, frozenset[str]] = {
    "falco": frozenset({"smoke", "netpol", "falco", "falco-audit", "alert-pipeline"}),
    "flagger": frozenset(
        {
            "smoke",
            "netpol",
            "admission",
            "flux-tenancy",
            "canary-promote",
            "canary-rollback",
            "stop-sequence",
        }
    ),
    "flagger-metrics": frozenset(
        {"smoke", "netpol", "admission", "flux-tenancy", "canary-promote", "canary-rollback"}
    ),
    "keycloak": frozenset(
        {"smoke", "netpol", "keycloak", "keycloak-client-assertion", "restore-test-cronjob"}
    ),
    "kured": frozenset({"smoke", "netpol", "node-drain"}),
    "redis": frozenset({"smoke", "netpol", "redis-ha"}),
    "redis-ca": frozenset({"smoke", "netpol", "admission", "redis-tls"}),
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
        if suite.name in FULL_PLATFORM_SUITES:
            buckets[0].append(suite)
            loads[0] += weights.get(suite.name, DEFAULT_WEIGHT_SECONDS)
    for suite in ordered:
        if suite.name in FULL_PLATFORM_SUITES:
            continue
        target = min(range(shard_count), key=lambda idx: (loads[idx], len(buckets[idx]), idx))
        buckets[target].append(suite)
        loads[target] += weights.get(suite.name, DEFAULT_WEIGHT_SECONDS)
    return [
        sorted(
            bucket,
            key=lambda path: (-weights.get(path.name, DEFAULT_WEIGHT_SECONDS), path.name),
        )
        for bucket in buckets
    ]


def select_shard(
    suites: Sequence[Path],
    index: int,
    total: int,
    weights: Mapping[str, int] = SUITE_WEIGHTS_SECONDS,
) -> list[Path]:
    if total < 1 or index < 1 or index > total:
        raise ValueError(f"invalid shard {index}/{total}")
    return partition(suites, total, weights)[index - 1]


def prunable_components(
    selected: Sequence[Path],
    index: int,
    known_suites: Mapping[str, int] = SUITE_WEIGHTS_SECONDS,
) -> list[str]:
    """Optional Flux Kustomization names safe to omit on shard `index` (shard 1 stays full)."""
    if index == 1:
        return []
    names = {suite.name for suite in selected}
    if any(name not in known_suites for name in names):
        return []
    return sorted(
        component
        for component, consumers in PRUNABLE_COMPONENTS.items()
        if names.isdisjoint(consumers)
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tests-dir", type=Path, required=True)
    parser.add_argument("--shard", required=True)
    parser.add_argument(
        "--without-args",
        action="store_true",
        help="print optional platform component names that this shard does not need",
    )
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
    selected = select_shard(suites, index, total)
    if args.without_args:
        for component in prunable_components(selected, index):
            print(component)
        return 0
    for suite in selected:
        print(suite)
    return 0


if __name__ == "__main__":
    sys.exit(main())
