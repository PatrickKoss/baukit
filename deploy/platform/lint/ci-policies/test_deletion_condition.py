"""Check that policies let a deletion finish and still judge an edit during it.

Removing a finalizer is an UPDATE. A policy that judges the unchanged object again keeps it forever
when the object predates the policy. Offline, kyverno gives an UPDATE the same object on both
sides, so these tests write the old object into a copy of the policy.
"""

from __future__ import annotations

import copy
import json
import re
import tempfile
import unittest
from pathlib import Path

import yaml
from kyverno_suites import parse_results
from run_ci_policies import run_command

POLICIES = Path(__file__).resolve().parents[2] / "kyverno-policies/policies"
VALIDATING_KINDS = {"ValidatingPolicy", "ImageValidatingPolicy"}
CONDITION = "not-an-unchanged-object-in-deletion"
OLD_OBJECT = "request.oldObject"
# Kyverno derives the workload rules of a Pod policy by replacing this text in every expression.
REWRITTEN_FOR_WORKLOADS = re.compile(r"object\.(spec|metadata)\b")
# These match DELETE and decide by who asks, so an object that predates them cannot get stuck: they
# trust the garbage collector, which removes the finalizers. Their subject is a label or a reserved
# name, and nobody else may edit such an object while it is being deleted either.
JUDGES_DELETIONS_ITSELF = {"protect-platform-database-credentials", "protect-tenant-metrics-proxy"}

TENANT = {
    "apiVersion": "cli.kyverno.io/v1alpha1",
    "kind": "ClusterResource",
    "metadata": {"name": "namespaces"},
    "spec": {
        "resources": [
            {
                "apiVersion": "v1",
                "kind": "Namespace",
                "metadata": {"name": "shop", "labels": {"baukit.dev/tenant": "true"}},
            }
        ]
    },
}
POD_TEMPLATE = {
    "metadata": {"labels": {"app": "stuck"}},
    "spec": {
        "restartPolicy": "Never",
        "containers": [{"name": "main", "image": "ghcr.io/example/shop:1.0.0"}],
    },
}


def in_deletion(api_version: str, kind: str, **fields: object) -> dict:
    return {
        "apiVersion": api_version,
        "kind": kind,
        "metadata": {
            "name": "stuck",
            "namespace": "shop",
            "labels": {"app": "stuck"},
            "deletionTimestamp": "2026-01-01T00:00:00Z",
            "finalizers": ["example.com/cleanup", "example.com/other"],
        },
        **fields,
    }


JOB = in_deletion("batch/v1", "Job", spec={"template": POD_TEMPLATE})
DEPLOYMENT = in_deletion(
    "apps/v1",
    "Deployment",
    spec={"selector": {"matchLabels": {"app": "stuck"}}, "template": POD_TEMPLATE},
)
ROLE = in_deletion(
    "rbac.authorization.k8s.io/v1",
    "Role",
    rules=[{"apiGroups": [""], "resources": ["secrets"], "verbs": ["list"]}],
)


def edited(original: dict, name: str, path: tuple[str, ...], value: object) -> dict:
    changed = copy.deepcopy(original)
    target = changed
    for key in path[:-1]:
        target = target.setdefault(key, {})
    target[path[-1]] = value
    changed["metadata"]["name"] = name
    return changed


def finalizer_removed(original: dict) -> dict:
    return edited(original, "finalizer-removed", ("metadata", "finalizers"), ["example.com/other"])


EDITS = {
    "validate-jobs": (
        JOB,
        [
            edited(JOB, "spec-edited", ("spec", "activeDeadlineSeconds"), 600),
            edited(JOB, "label-edited", ("metadata", "labels", "app"), "other"),
            edited(JOB, "annotation-added", ("metadata", "annotations"), {"example.com/a": "b"}),
        ],
    ),
    "require-readonly-rootfs": (
        DEPLOYMENT,
        [edited(DEPLOYMENT, "spec-edited", ("spec", "replicas"), 3)],
    ),
    "restrict-rbac-escalation": (
        ROLE,
        [
            edited(
                ROLE,
                "rules-edited",
                ("rules",),
                [{"apiGroups": [""], "resources": ["secrets"], "verbs": ["watch"]}],
            )
        ],
    ),
}


def cel(value: object) -> str:
    """The JSON value as CEL, with dyn() around each member because CEL literals hold one type."""
    if isinstance(value, dict):
        return "{" + ", ".join(f"{json.dumps(k)}: dyn({cel(v)})" for k, v in value.items()) + "}"
    if isinstance(value, list):
        return "[" + ", ".join(f"dyn({cel(item)})" for item in value) + "]"
    return json.dumps(value)


def policies() -> dict[str, dict]:
    documents = [
        document
        for path in sorted(POLICIES.glob("*.yaml"))
        for document in yaml.safe_load_all(path.read_text())
    ]
    return {
        policy["metadata"]["name"]: policy
        for policy in documents
        if policy["kind"] in VALIDATING_KINDS
    }


def judges_updates(policy: dict) -> bool:
    return any(
        {"UPDATE", "*"} & set(rule["operations"])
        for rule in policy["spec"]["matchConstraints"]["resourceRules"]
    )


def condition_of(policy: dict) -> str | None:
    for condition in policy["spec"].get("matchConditions", []):
        if condition["name"] == CONDITION:
            return condition["expression"]
    return None


def write_case(directory: Path, policy: dict, original: dict, edits: list[dict]) -> None:
    admitted = finalizer_removed(original)
    changed = copy.deepcopy(policy)
    for condition in changed["spec"]["matchConditions"]:
        condition["expression"] = condition["expression"].replace(
            OLD_OBJECT, f"dyn({cel(original)})"
        )
    rows = [(admitted, "skip"), *((edit, "fail") for edit in edits)]
    name = policy["metadata"]["name"]
    test = {
        "apiVersion": "cli.kyverno.io/v1alpha1",
        "kind": "Test",
        "metadata": {"name": name},
        "policies": ["policy.yaml"],
        "resources": ["resources.yaml"],
        "clusterResources": ["tenant.yaml"],
        "results": [
            {
                "isValidatingPolicy": True,
                "policy": name,
                "kind": resource["kind"],
                "operation": "UPDATE",
                "resources": [resource["metadata"]["name"]],
                "result": result,
            }
            for resource, result in rows
        ],
    }
    directory.mkdir()
    (directory / "policy.yaml").write_text(yaml.safe_dump(changed))
    (directory / "resources.yaml").write_text(yaml.safe_dump_all(row[0] for row in rows))
    (directory / "tenant.yaml").write_text(yaml.safe_dump(TENANT))
    (directory / "kyverno-test.yaml").write_text(yaml.safe_dump(test))


class DeletionConditionTest(unittest.TestCase):
    def test_every_policy_on_updates_carries_the_same_condition(self) -> None:
        conditions = {
            name: condition_of(policy)
            for name, policy in policies().items()
            if judges_updates(policy) and name not in JUDGES_DELETIONS_ITSELF
        }
        self.assertEqual([name for name, found in conditions.items() if found is None], [])
        self.assertEqual(len(set(conditions.values())), 1)

    def test_workload_rules_keep_the_condition_as_written(self) -> None:
        expression = condition_of(policies()["validate-jobs"])
        self.assertIsNotNone(expression)
        self.assertNotRegex(str(expression), REWRITTEN_FOR_WORKLOADS)

    def test_a_finalizer_comes_off_and_an_edit_is_judged(self) -> None:
        known = policies()
        with tempfile.TemporaryDirectory() as work:
            for name, (original, edits) in EDITS.items():
                write_case(Path(work) / name, known[name], original, edits)
            _, output = run_command(
                ["kyverno", "test", work, "--detailed-results", "--output-format", "json"]
            )
        rows = parse_results(output)
        self.assertTrue(rows, output)
        self.assertEqual([row for row in rows or [] if row.get("RESULT") != "Pass"], [], output)
        skipped = {
            (str(row["POLICY"]), str(row["RESOURCE"]).rpartition("/")[2])
            for row in rows or []
            if row.get("Message") == "skip"
        }
        self.assertEqual(skipped, {(name, "finalizer-removed") for name in EDITS}, output)


if __name__ == "__main__":
    unittest.main()
