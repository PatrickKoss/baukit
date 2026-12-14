from __future__ import annotations

import re
import unittest
from pathlib import Path

from test_flux_tenancy import PLATFORM, VIEW_VERBS, by_kind, rendered

POLICY_KINDS = ("ValidatingPolicy", "ImageValidatingPolicy")
REPORTS_LABEL = "rbac.kyverno.io/aggregate-to-reports-controller"
VIEW_LABEL = "rbac.authorization.k8s.io/aggregate-to-view"
CORE = ""
WILDCARD = "*"

# The chart binds the reports controller to the built-in `view` role and adds a core role for its
# own objects and namespaces. `view` leaves out Secrets, RBAC objects and custom resources.
# https://kubernetes.io/docs/reference/access-authn-authz/rbac/#user-facing-roles
READABLE_IN_EVERY_CLUSTER = {
    (CORE, "namespaces"),
    (CORE, "pods"),
    (CORE, "services"),
    ("apps", "daemonsets"),
    ("apps", "deployments"),
    ("apps", "replicasets"),
    ("apps", "statefulsets"),
    ("autoscaling", "horizontalpodautoscalers"),
    ("batch", "cronjobs"),
    ("batch", "jobs"),
    ("networking.k8s.io", "ingresses"),
    ("networking.k8s.io", "networkpolicies"),
    ("policy", "poddisruptionbudgets"),
}
# `flux install` aggregates read access to its own API groups into `view` before Kyverno installs.
FLUX_VIEW_GROUPS = {
    "helm.toolkit.fluxcd.io",
    "kustomize.toolkit.fluxcd.io",
    "notification.toolkit.fluxcd.io",
}

Kind = tuple[str, str]
LISTED = re.compile(r'resource\.List\("(?:([^"/]+)/)?[^"/]+",\s*"([^"]+)"')


def background_kinds(policies: list[dict]) -> dict[Kind, set[str]]:
    kinds: dict[Kind, set[str]] = {}
    for policy in policies:
        spec = policy["spec"]
        if not spec.get("evaluation", {}).get("background", {}).get("enabled", True):
            continue
        for rule in spec["matchConstraints"]["resourceRules"]:
            for group in rule["apiGroups"]:
                for resource in rule["resources"]:
                    kinds.setdefault((group, resource), set()).add(policy["metadata"]["name"])
        for variable in spec.get("variables", []):
            for group, resource in LISTED.findall(variable["expression"]):
                kinds.setdefault((group, resource), set()).add(policy["metadata"]["name"])
    return kinds


def readable_by_default(kind: Kind) -> bool:
    group, resource = kind
    return kind in READABLE_IN_EVERY_CLUSTER or (group in FLUX_VIEW_GROUPS and "/" not in resource)


def roles_with(docs: list[dict], *labels: str) -> list[dict]:
    return [
        role
        for role in by_kind(docs, "ClusterRole")
        if any(role["metadata"].get("labels", {}).get(label) == "true" for label in labels)
    ]


def granted_kinds(roles: list[dict]) -> set[Kind]:
    return {
        (group, resource)
        for role in roles
        for rule in role["rules"]
        if set(VIEW_VERBS) <= set(rule["verbs"])
        for group in rule["apiGroups"]
        for resource in rule["resources"]
    }


class KyvernoBackgroundScanTest(unittest.TestCase):
    def setUp(self) -> None:
        policies = rendered(PLATFORM / "kyverno-policies")
        self.scanned = background_kinds(
            [doc for kind in POLICY_KINDS for doc in by_kind(policies, kind)]
        )
        self.roles = roles_with(rendered(PLATFORM / "kyverno"), REPORTS_LABEL)

    def test_the_reports_controller_reads_every_kind_a_background_policy_reads(self) -> None:
        granted = granted_kinds(self.roles)
        unreadable = {
            kind: sorted(names)
            for kind, names in self.scanned.items()
            if kind not in granted and not readable_by_default(kind)
        }
        self.assertEqual(unreadable, {})

    def test_the_grant_names_no_kind_beyond_the_scanned_ones(self) -> None:
        needed = {kind for kind in self.scanned if not readable_by_default(kind)}
        self.assertEqual(granted_kinds(self.roles) - needed, set())
        for role in self.roles:
            for rule in role["rules"]:
                self.assertEqual(rule["verbs"], VIEW_VERBS)

    def test_no_base_lets_the_reports_controller_read_secrets(self) -> None:
        for path in sorted(PLATFORM.glob("*/kustomization.yaml")):
            base: Path = path.parent
            if base.name == "overlays":
                continue
            with self.subTest(base=base.name):
                for role in roles_with(rendered(base), REPORTS_LABEL, VIEW_LABEL):
                    for rule in role["rules"]:
                        named = {resource.split("/")[0] for resource in rule["resources"]}
                        self.assertNotIn("secrets", named)
                        self.assertNotIn(WILDCARD, named)


if __name__ == "__main__":
    unittest.main()
