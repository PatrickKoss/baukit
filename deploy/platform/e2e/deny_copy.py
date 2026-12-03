"""Build Deny copies of the Audit tenant policies for e2e tenant-policies, scoped to one namespace each."""

from __future__ import annotations

import argparse
import copy
import json
import sys

COPY_LABEL = "baukit.dev/e2e-deny-copy"
COPY_PREFIX = "e2e-deny-"
PSA_LABELS = {
    "pod-security.kubernetes.io/enforce": "restricted",
    "pod-security.kubernetes.io/enforce-version": "v1.37",
    "pod-security.kubernetes.io/audit": "restricted",
    "pod-security.kubernetes.io/warn": "restricted",
}
CLUSTER_SCOPED = {"clusterroles", "clusterrolebindings", "namespaces", "persistentvolumes"}
# Audit policy name -> whether its namespace is a tenant. require-memory-limit-equals-request runs
# outside a tenant: the generated LimitRange gives every tenant container a CPU limit.
COPIES = {
    "disallow-secrets-in-env": True,
    "require-workload-netpol": True,
    "require-memory-limit-equals-request": False,
    "require-pdb-for-replicated": True,
    "require-priorityclass": True,
    "require-pod-antiaffinity": True,
    "restrict-secret-list-rbac": False,
}


class CopyError(Exception):
    pass


def copy_name(policy_name: str) -> str:
    return COPY_PREFIX + policy_name


def namespaced_rules(rules: list[dict]) -> list[dict]:
    kept = []
    for rule in rules:
        resources = [r for r in rule.get("resources", []) if r not in CLUSTER_SCOPED]
        if resources:
            kept.append({**rule, "resources": resources})
    return kept


def deny_copy(policy: dict) -> dict:
    name = policy["metadata"]["name"]
    if name not in COPIES:
        raise CopyError(f"{name} has no Deny copy case")
    spec = copy.deepcopy(policy["spec"])
    spec["validationActions"] = ["Deny"]
    spec["evaluation"] = {**spec.get("evaluation", {}), "background": {"enabled": False}}
    spec["autogen"] = {"podControllers": {"controllers": []}}
    constraints = spec["matchConstraints"]
    constraints["resourceRules"] = namespaced_rules(constraints.get("resourceRules", []))
    if not constraints["resourceRules"]:
        raise CopyError(f"{name} matches no namespaced resource")
    selector = constraints.setdefault("namespaceSelector", {})
    selector["matchLabels"] = {**selector.get("matchLabels", {}), COPY_LABEL: name}
    return {
        "apiVersion": policy["apiVersion"],
        "kind": policy["kind"],
        "metadata": {
            "name": copy_name(name),
            "labels": {"app.kubernetes.io/part-of": "e2e-tenant-policies"},
        },
        "spec": spec,
    }


def namespace(policy_name: str) -> dict:
    labels = {**PSA_LABELS, COPY_LABEL: policy_name}
    if COPIES[policy_name]:
        labels["baukit.dev/tenant"] = "true"
    return {
        "apiVersion": "v1",
        "kind": "Namespace",
        "metadata": {"name": copy_name(policy_name), "labels": labels},
    }


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("names", help="print the policies that get a Deny copy")
    commands.add_parser("tenants", help="print the copy namespaces that are tenants")
    commands.add_parser("policy", help="read a policy as JSON on stdin, print its Deny copy")
    ns = commands.add_parser("namespace", help="print the namespace of a policy's copy")
    ns.add_argument("policy")
    args = parser.parse_args(argv)
    if args.command == "names":
        print("\n".join(COPIES))
    elif args.command == "tenants":
        print("\n".join(copy_name(name) for name, tenant in COPIES.items() if tenant))
    elif args.command == "policy":
        try:
            print(json.dumps(deny_copy(json.load(sys.stdin))))
        except CopyError as error:
            print(f"ERROR: {error}", file=sys.stderr)
            return 1
    else:
        if args.policy not in COPIES:
            print(f"ERROR: {args.policy} has no Deny copy case", file=sys.stderr)
            return 1
        print(json.dumps(namespace(args.policy)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
