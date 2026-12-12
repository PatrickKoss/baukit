"""The component and its policies agree on names, and Kyverno reads no other Secret."""

from __future__ import annotations

import unittest

from test_flux_tenancy import PLATFORM, by_kind, rendered
from test_kyverno_background_scan import roles_with

NAMESPACE = "shop-prod"
OWNER = "web-shop-owner"
COPY = f"platform-db-{OWNER}"
SOURCE = f"{OWNER}-password"
MAPPING = "baukit.dev/credentials-namespace"
BACKGROUND = {
    "kind": "ServiceAccount",
    "name": "kyverno-background-controller",
    "namespace": "kyverno",
}
BACKGROUND_LABELS = (
    "rbac.kyverno.io/aggregate-to-background-controller",
    "rbac.authorization.k8s.io/aggregate-to-view",
)
WILDCARD = "*"


def secret_grants(docs: list[dict]) -> dict[tuple[str, str], list[str]]:
    """Verbs per (namespace, Secret) that the background controller gets through a RoleBinding."""
    roles = {(r["metadata"]["namespace"], r["metadata"]["name"]): r for r in by_kind(docs, "Role")}
    grants: dict[tuple[str, str], list[str]] = {}
    for binding in by_kind(docs, "RoleBinding"):
        if BACKGROUND not in binding["subjects"]:
            continue
        namespace = binding["metadata"]["namespace"]
        for rule in roles[namespace, binding["roleRef"]["name"]]["rules"]:
            for name in rule.get("resourceNames", [WILDCARD]):
                grants[namespace, name] = rule["verbs"]
    return grants


class TenantDatabaseTest(unittest.TestCase):
    def setUp(self) -> None:
        self.docs = rendered(PLATFORM / "lint/tenant-database-universe")
        policies = rendered(PLATFORM / "kyverno-policies")
        self.policies = {doc["metadata"]["name"]: doc for doc in policies}

    def test_kyverno_gets_one_source_and_updates_one_copy(self) -> None:
        self.assertEqual(
            secret_grants(self.docs),
            {("postgres", SOURCE): ["get"], (NAMESPACE, COPY): ["get", "update"]},
        )
        self.assertEqual(by_kind(self.docs, "ClusterRole"), [])
        self.assertEqual(by_kind(self.docs, "ClusterRoleBinding"), [])

    def test_the_role_maps_to_the_namespace_of_its_empty_copy(self) -> None:
        [owner] = [
            role
            for role in by_kind(self.docs, "DatabaseRole")
            if MAPPING in role["metadata"].get("annotations", {})
        ]
        self.assertEqual(owner["metadata"]["name"], OWNER)
        self.assertEqual(owner["metadata"]["annotations"][MAPPING], NAMESPACE)
        self.assertEqual(
            owner["spec"]["password"],
            {"mode": "generate", "duration": "720h", "renewBefore": "168h"},
        )
        [copy] = by_kind(self.docs, "Secret")
        self.assertEqual(copy["metadata"]["namespace"], NAMESPACE)
        self.assertEqual(copy["metadata"]["name"], COPY)
        self.assertEqual(
            copy["metadata"]["annotations"], {"kustomize.toolkit.fluxcd.io/ssa": "IfNotPresent"}
        )
        self.assertEqual({"data", "stringData"} & copy.keys(), set())

    def test_the_policies_use_the_names_of_the_component(self) -> None:
        copy = self.policies["copy-database-credentials"]["spec"]
        variables = {entry["name"]: entry["expression"] for entry in copy["variables"]}
        prefix = COPY.removesuffix(OWNER)
        self.assertIn(f'replace("{prefix}", "", 1)', variables["roleName"])
        self.assertIn(f'"{MAPPING}"', variables["copyNamespace"])
        self.assertIn(
            f'"postgres", variables.roleName + "{SOURCE.removeprefix(OWNER)}"', variables["source"]
        )
        self.assertIn(f'"{prefix}" +', copy["targetMatchConstraints"]["expression"])
        guard = self.policies["protect-platform-database-credentials"]["spec"]
        self.assertIn(f'startsWith("{prefix}")', guard["matchConditions"][0]["expression"])
        variables = {entry["name"]: entry["expression"] for entry in guard["variables"]}
        self.assertIn(
            f'"system:serviceaccount:{BACKGROUND["namespace"]}:{BACKGROUND["name"]}"',
            variables["kyverno"],
        )

    def test_the_scheduled_resync_starts_the_copy_of_the_same_role(self) -> None:
        resync = self.policies["resync-database-credentials"]["spec"]
        self.assertNotIn("targetMatchConstraints", resync, "Kyverno would skip it on schedule")
        self.assertTrue(resync["evaluation"]["mutateExisting"]["enabled"])
        [turned] = [c for c in by_kind(self.docs, "ConfigMap") if c["metadata"]["name"] == COPY]
        self.assertEqual(turned["metadata"]["namespace"], "postgres")
        selector = resync["matchConstraints"]["objectSelector"]["matchLabels"]
        self.assertEqual(turned["metadata"]["labels"], selector)
        copy = self.policies["copy-database-credentials"]["spec"]
        self.assertFalse(copy["evaluation"]["skipBackgroundRequests"])
        config_map_update = {
            "apiGroups": [""],
            "apiVersions": ["v1"],
            "operations": ["UPDATE"],
            "resources": ["configmaps"],
        }
        self.assertIn(config_map_update, copy["matchConstraints"]["resourceRules"])
        self.assertIn(config_map_update, resync["matchConstraints"]["resourceRules"])

    def test_no_base_lets_the_background_controller_read_every_secret(self) -> None:
        for base in ("kyverno", "kyverno-policies", "cnpg", "postgres-cluster"):
            with self.subTest(base=base):
                docs = rendered(PLATFORM / base)
                self.assertEqual(
                    [key for key in secret_grants(docs) if key[1] == WILDCARD],
                    [],
                )
                for role in roles_with(docs, *BACKGROUND_LABELS):
                    for rule in role["rules"]:
                        named = {resource.split("/")[0] for resource in rule["resources"]}
                        self.assertEqual({"secrets", WILDCARD} & named, set(), role["metadata"])


if __name__ == "__main__":
    unittest.main()
