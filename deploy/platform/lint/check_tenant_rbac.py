#!/usr/bin/env python3
"""Fail when the rendered platform gives tenants a write right that tenant-write-access.toml lacks.

Every tenant namespace binds ClusterRole admin to its flux-reconciler. Kubernetes adds the rules of
every ClusterRole labelled aggregate-to-admin, -edit or -view to admin, so a chart can hand a tenant
the objects of a controller that works with more rights than the tenant. The rendered rights and the
list must be equal, so a chart upgrade that adds or drops one fails until someone reviews it.
"""

from __future__ import annotations

import argparse
import re
import sys
import tomllib
from collections.abc import Iterable
from dataclasses import dataclass, field
from pathlib import Path

import helm_yaml

ALLOWLIST = Path(__file__).resolve().parent / "tenant-write-access.toml"
CLUSTER_ROLE = re.compile(r"^kind: \"?ClusterRole\"?\s*$", re.MULTILINE)
USER_FACING_ROLES = ("admin", "edit", "view")
AGGREGATE_LABELS = tuple(
    f"rbac.authorization.k8s.io/aggregate-to-{role}" for role in USER_FACING_ROLES
)
READ_VERBS = {"get", "list", "watch"}


class RoleError(Exception):
    pass


@dataclass
class Grant:
    verbs: set[str] = field(default_factory=set)
    origins: set[str] = field(default_factory=set)


def reaches_tenants(role: dict) -> bool:
    metadata = role.get("metadata") or {}
    labels = metadata.get("labels") or {}
    return metadata.get("name") in USER_FACING_ROLES or any(
        labels.get(label) == "true" for label in AGGREGATE_LABELS
    )


def rendered_roles(directory: Path) -> list[tuple[str, dict]]:
    """Return each rendered ClusterRole with the name of the file that holds it."""
    found = [
        (path.name, document)
        for path in sorted(directory.glob("*.yaml"))
        for document in helm_yaml.split_documents(path.read_text())
        if CLUSTER_ROLE.search(document)
    ]
    parsed = helm_yaml.parse_documents([document for _, document in found])
    return [(name, role) for (name, _), role in zip(found, parsed, strict=True)]


def tenant_writes(roles: Iterable[tuple[str, dict]]) -> dict[str, Grant]:
    """Map "<API group>/<resource>" to the write verbs that reach a tenant."""
    grants: dict[str, Grant] = {}
    for file_name, role in roles:
        if not reaches_tenants(role):
            continue
        origin = f"{role['metadata']['name']} ({file_name})"
        if role.get("aggregationRule"):
            raise RoleError(f"{origin} aggregates other ClusterRoles, which this check cannot read")
        for rule in role.get("rules") or []:
            writes = set(rule.get("verbs") or []) - READ_VERBS
            if not writes:
                continue
            for group in rule.get("apiGroups") or []:
                for resource in rule.get("resources") or []:
                    grant = grants.setdefault(f"{group}/{resource}", Grant())
                    grant.verbs |= writes
                    grant.origins.add(origin)
    return grants


def load_allowlist(path: Path) -> dict[str, set[str]]:
    return {
        resource: set(verbs)
        for resource, verbs in tomllib.loads(path.read_text())["writes"].items()
    }


def compare(grants: dict[str, Grant], allowed: dict[str, set[str]]) -> list[str]:
    problems = []
    for resource, grant in sorted(grants.items()):
        extra = grant.verbs - allowed.get(resource, set())
        if extra:
            problems.append(
                f"tenants may {', '.join(sorted(extra))} {resource} through"
                f" {', '.join(sorted(grant.origins))}"
            )
    for resource, verbs in sorted(allowed.items()):
        rendered = grants[resource].verbs if resource in grants else set()
        stale = verbs - rendered
        if stale:
            problems.append(
                f"no rendered ClusterRole lets tenants {', '.join(sorted(stale))} {resource}"
            )
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--rendered", type=Path, required=True)
    parser.add_argument("--allowlist", type=Path, default=ALLOWLIST)
    args = parser.parse_args(argv)
    try:
        grants = tenant_writes(rendered_roles(args.rendered))
    except (helm_yaml.YamlError, RoleError) as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    problems = compare(grants, load_allowlist(args.allowlist))
    for problem in problems:
        print(f"ERROR: {problem}", file=sys.stderr)
    if problems:
        print(
            f"Review the right before {args.allowlist.name} changes: switch it off in the chart"
            " when a tenant could act through the controller that reads the object.",
            file=sys.stderr,
        )
        return 1
    print(f"tenant RBAC: {len(grants)} resources tenants write, all listed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
