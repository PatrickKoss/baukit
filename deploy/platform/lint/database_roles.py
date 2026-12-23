#!/usr/bin/env python3
"""Fail when a login of the product's processes can act as the owner of its database.

    kustomize build deploy/postgres > database.yaml
    database_roles.py database.yaml

Takes the built components/tenant-database, or hand-written DatabaseRole and Database objects. A
login counts as one of the processes unless its DatabaseRole has the label
baukit.dev/database-login: migration. The lint sees manifests only: README.md of the component has
the query that finds a GRANT that someone ran by hand.
"""

from __future__ import annotations

import argparse
import sys
from collections import Counter
from pathlib import Path

import yaml

LOGIN_LABEL = "baukit.dev/database-login"
MIGRATION = "migration"


def is_migration_login(role: dict) -> bool:
    return role["metadata"].get("labels", {}).get(LOGIN_LABEL) == MIGRATION


def reachable(role: str, parents: dict[str, list[str]]) -> set[str]:
    """Every role that `role` is a member of, directly or through another role."""
    found: set[str] = set()
    waiting = list(parents.get(role, []))
    while waiting:
        parent = waiting.pop()
        if parent not in found:
            found.add(parent)
            waiting.extend(parents.get(parent, []))
    return found


def cluster_findings(roles: list[dict], databases: list[dict]) -> list[str]:
    names = Counter(role["spec"]["name"] for role in roles)
    found = [
        f"role {name} has {count} DatabaseRoles on one cluster, and CNPG applies only one"
        for name, count in names.items()
        if count > 1
    ]
    parents = {role["spec"]["name"]: role["spec"].get("inRoles", []) for role in roles}
    logins = [role for role in roles if role["spec"].get("login")]
    groups = {
        entry["name"]
        for database in databases
        for entry in database["spec"].get("permissions", {}).get("connect", [])
    }
    for database in databases:
        name, owner = database["spec"]["name"], database["spec"]["owner"]
        members = [
            login
            for login in logins
            if {name, owner} & (reachable(login["spec"]["name"], parents) | {login["spec"]["name"]})
        ]
        for login in members:
            role = login["spec"]["name"]
            owns = owner == role or owner in reachable(role, parents)
            if owns and not is_migration_login(login):
                found.append(f"login {role} can act as {owner}, which owns database {name}")
            if not owns and is_migration_login(login):
                found.append(
                    f"migration login {role} is no member of {owner}, which owns database {name}"
                )
        if name in groups:
            found.append(f"database {name} has the name of a group, so pg_hba admits its members")
    return found


def findings(docs: list[dict]) -> list[str]:
    def on(cluster: str, kind: str) -> list[dict]:
        return [
            doc
            for doc in docs
            if doc.get("kind") == kind and doc["spec"]["cluster"]["name"] == cluster
        ]

    clusters = {doc["spec"]["cluster"]["name"] for doc in docs if doc.get("kind") == "Database"}
    return [
        finding
        for cluster in sorted(clusters)
        for finding in cluster_findings(on(cluster, "DatabaseRole"), on(cluster, "Database"))
    ]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("manifests", type=Path, nargs="+")
    args = parser.parse_args()
    docs = [
        doc
        for path in args.manifests
        for doc in yaml.safe_load_all(path.read_text())
        if isinstance(doc, dict)
    ]
    if not any(doc.get("kind") == "Database" for doc in docs):
        print("database roles: no Database in the manifests", file=sys.stderr)
        return 2
    found = findings(docs)
    for finding in found:
        print(f"database roles: {finding}", file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    raise SystemExit(main())
