"""The component and its policies agree on names, and Kyverno reads no other Secret."""

from __future__ import annotations

import itertools
import re
import unittest
from datetime import timedelta

from test_flux_tenancy import PLATFORM, by_kind, rendered
from test_kyverno_background_scan import roles_with

NAMESPACE = "shop-prod"
APP = "web-shop-app"
LOGINS = [f"{APP}-a", f"{APP}-b"]
COPY = f"platform-db-{APP}"
MIGRATE = "web-shop-migrate"
MIGRATE_COPY = f"platform-db-{MIGRATE}"
SOURCE_SUFFIX = "-password"
DIRECT = "web-shop-direct"
CERTIFICATE = f"{DIRECT}-client-cert"
CERTIFICATE_COPY = f"platform-db-{DIRECT}"
MIGRATE_DIRECT = "web-shop-migrate-direct"
MIGRATE_CERTIFICATE_COPY = f"platform-db-{MIGRATE_DIRECT}"
PLACEHOLDER = {"kustomize.toolkit.fluxcd.io/ssa": "IfNotPresent"}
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
KYVERNO_SCAN = timedelta(hours=1)
KUBELET_REFRESH = timedelta(seconds=90)
SECRET_RELOAD = timedelta(seconds=15)
# A missed copy waits for the next scan, then the pod has to read it.
SWITCH = KYVERNO_SCAN + KUBELET_REFRESH + SECRET_RELOAD
CREATION_SKEW = timedelta(minutes=30)
LATENESS = timedelta(minutes=1)
TEN_YEARS = timedelta(days=3653)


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


def hours(duration: str) -> timedelta:
    return timedelta(hours=int(duration.removesuffix("h")))


def placeholder_pattern(policy: dict) -> str:
    """The name pattern that makes an empty Secret and a resync ConfigMap triggers of a copy."""
    [condition] = policy["spec"]["matchConditions"]
    [pattern] = set(re.findall(r'matches\("(\^platform-db-[^"]+)"\)', condition["expression"]))
    return pattern


def shortest_notice(
    passwords: list[dict], created: tuple[timedelta, ...], late: tuple[timedelta, ...]
) -> timedelta:
    """The least time between the moment the copy switched away from a login and its rotation.

    CNPG rotates a login `renewBefore` before its password expires, and `late` is how long that
    takes on top. The copy holds the login that expires last.
    """
    issued = list(created)
    lifetime = [hours(password["duration"]) for password in passwords]
    period = [
        life - hours(password["renewBefore"])
        for life, password in zip(lifetime, passwords, strict=True)
    ]
    ends = [at + life for at, life in zip(issued, lifetime, strict=True)]
    held, since = ends.index(max(ends)), max(issued)
    shortest = TEN_YEARS
    while True:
        due = [at + every + slack for at, every, slack in zip(issued, period, late, strict=True)]
        now = min(due)
        if now > TEN_YEARS:
            return shortest
        turned = due.index(now)
        shortest = min(shortest, now - since if turned != held else timedelta(0))
        issued[turned] = now
        ends[turned] = now + lifetime[turned]
        latest = ends.index(max(ends))
        if latest != held:
            held, since = latest, now


class TenantDatabaseTest(unittest.TestCase):
    def setUp(self) -> None:
        self.docs = rendered(PLATFORM / "lint/tenant-database-universe")
        policies = rendered(PLATFORM / "kyverno-policies")
        self.policies = {doc["metadata"]["name"]: doc for doc in policies}

    def test_kyverno_gets_the_three_sources_and_updates_the_two_copies(self) -> None:
        self.assertEqual(
            secret_grants(self.docs),
            {("postgres", f"{login}{SOURCE_SUFFIX}"): ["get"] for login in (*LOGINS, MIGRATE)}
            | {(NAMESPACE, name): ["get", "update"] for name in (COPY, MIGRATE_COPY)},
        )
        self.assertEqual(by_kind(self.docs, "ClusterRole"), [])
        self.assertEqual(by_kind(self.docs, "ClusterRoleBinding"), [])

    def test_every_login_maps_to_the_namespace_of_its_empty_copy(self) -> None:
        mapped = {
            role["metadata"]["name"]: role["metadata"]["annotations"][MAPPING]
            for role in by_kind(self.docs, "DatabaseRole")
            if MAPPING in role["metadata"].get("annotations", {})
        }
        self.assertEqual(mapped, dict.fromkeys([*LOGINS, MIGRATE], NAMESPACE))
        copies = by_kind(self.docs, "Secret")
        self.assertEqual({c["metadata"]["name"] for c in copies}, {COPY, MIGRATE_COPY})
        for copy in copies:
            self.assertEqual(copy["metadata"]["namespace"], NAMESPACE)
            self.assertEqual(copy["metadata"]["annotations"], PLACEHOLDER)
            self.assertEqual({"data", "stringData"} & copy.keys(), set())

    def test_the_policies_use_the_names_of_the_component(self) -> None:
        copy = self.policies["copy-database-credentials"]["spec"]
        variables = {entry["name"]: entry["expression"] for entry in copy["variables"]}
        conditions = {c["name"]: c["expression"] for c in copy["targetMatchConditions"]}
        prefix = COPY.removesuffix(APP)
        self.assertIn(f'replace("{prefix}", "", 1)', variables["name"])
        self.assertIn(f'"{MAPPING}"', conditions["mapped-namespace"])
        self.assertIn('endsWith("-migrate") ? [""] : ["-a", "-b"]', variables["logins"])
        self.assertIn(f'.metadata.name + "{SOURCE_SUFFIX}"', variables["source"])
        self.assertIn(f'"{prefix}" +', copy["targetMatchConstraints"]["expression"])
        guard = self.policies["protect-platform-database-credentials"]["spec"]
        self.assertIn(f'startsWith("{prefix}")', guard["matchConditions"][0]["expression"])
        variables = {entry["name"]: entry["expression"] for entry in guard["variables"]}
        self.assertIn(
            f'"system:serviceaccount:{BACKGROUND["namespace"]}:{BACKGROUND["name"]}"',
            variables["kyverno"],
        )

    def test_no_login_rotates_before_every_pod_has_the_other_one_for_ten_years(self) -> None:
        passwords = {
            role["metadata"]["name"]: role["spec"]["password"]
            for role in by_kind(self.docs, "DatabaseRole")
            if role["metadata"]["name"] in LOGINS
        }
        for skew, late in itertools.product(
            (-CREATION_SKEW, timedelta(0), CREATION_SKEW),
            itertools.product((timedelta(0), LATENESS), repeat=2),
        ):
            with self.subTest(skew=skew, late=late):
                notice = shortest_notice(
                    [passwords[login] for login in LOGINS], (timedelta(0), skew), late
                )
                self.assertGreater(notice, SWITCH)

    def test_kyverno_scans_at_the_interval_that_the_schedule_assumes(self) -> None:
        releases = by_kind(rendered(PLATFORM / "kyverno"), "HelmRelease")
        names = [
            variable["name"]
            for release in releases
            for variable in release["spec"]["values"]
            .get("backgroundController", {})
            .get("extraEnvVars", [])
        ]
        self.assertNotIn("BACKGROUND_SCAN_INTERVAL", names)

    def test_the_scheduled_resync_starts_the_copy_of_the_same_role(self) -> None:
        resync = self.policies["resync-database-credentials"]["spec"]
        self.assertNotIn("targetMatchConstraints", resync, "Kyverno would skip it on schedule")
        self.assertTrue(resync["evaluation"]["mutateExisting"]["enabled"])
        turned = by_kind(self.docs, "ConfigMap")
        self.assertEqual({c["metadata"]["name"] for c in turned}, {COPY, MIGRATE_COPY})
        selector = resync["matchConstraints"]["objectSelector"]["matchLabels"]
        for config_map in turned:
            self.assertEqual(config_map["metadata"]["namespace"], "postgres")
            self.assertEqual(config_map["metadata"]["labels"], selector)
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


class TenantDatabaseCertificateTest(unittest.TestCase):
    def setUp(self) -> None:
        self.docs = rendered(PLATFORM / "lint/tenant-database-certificate-universe")
        self.policies = {
            doc["metadata"]["name"]: doc for doc in rendered(PLATFORM / "kyverno-policies")
        }

    def named(self, kind: str, name: str) -> dict:
        [found] = [doc for doc in by_kind(self.docs, kind) if doc["metadata"]["name"] == name]
        return found

    def test_kyverno_gets_two_more_sources_and_updates_two_more_copies(self) -> None:
        without = secret_grants(rendered(PLATFORM / "lint/tenant-database-universe"))
        self.assertEqual(
            secret_grants(self.docs),
            without
            | {
                ("postgres", CERTIFICATE): ["get"],
                ("postgres", f"{MIGRATE_DIRECT}-client-cert"): ["get"],
                (NAMESPACE, CERTIFICATE_COPY): ["get", "update"],
                (NAMESPACE, MIGRATE_CERTIFICATE_COPY): ["get", "update"],
            },
        )
        self.assertEqual(by_kind(self.docs, "ClusterRole"), [])
        self.assertEqual(by_kind(self.docs, "ClusterRoleBinding"), [])

    def test_the_component_leaves_the_password_logins_as_they_are(self) -> None:
        def key(doc: dict) -> tuple[str, str, str]:
            return doc["kind"], doc["metadata"].get("namespace", ""), doc["metadata"]["name"]

        before = {key(d): d for d in rendered(PLATFORM / "lint/tenant-database-universe")}
        after = {key(d): d for d in self.docs}
        self.assertEqual({k: after.get(k) for k in before}, before)

    def test_both_logins_map_to_the_namespace_of_their_empty_copies(self) -> None:
        for login in (DIRECT, MIGRATE_DIRECT):
            with self.subTest(login=login):
                role = self.named("DatabaseRole", login)
                self.assertEqual(role["metadata"]["annotations"], {MAPPING: NAMESPACE})
                copy = self.named("Secret", f"platform-db-{login}")
                self.assertEqual(copy["metadata"]["namespace"], NAMESPACE)
                self.assertEqual(copy["metadata"]["annotations"], PLACEHOLDER)
                self.assertEqual({"data", "stringData"} & copy.keys(), set())

    def test_the_policy_uses_the_names_of_the_component(self) -> None:
        copy = self.policies["copy-database-certificate"]["spec"]
        variables = {entry["name"]: entry["expression"] for entry in copy["variables"]}
        self.assertIn('replace("platform-db-", "", 1)', variables["name"])
        suffix = CERTIFICATE.removeprefix(DIRECT)
        self.assertIn(f'variables.name + "{suffix}"', variables["source"])

    def test_each_copy_policy_takes_only_its_own_placeholders(self) -> None:
        passwords = COPY, MIGRATE_COPY
        certificates = CERTIFICATE_COPY, MIGRATE_CERTIFICATE_COPY
        for policy, own, others in [
            ("copy-database-credentials", passwords, certificates),
            ("copy-database-certificate", certificates, passwords),
        ]:
            pattern = placeholder_pattern(self.policies[policy])
            for name in own:
                self.assertRegex(name, pattern)
            for name in others:
                self.assertNotRegex(name, pattern)

    def test_the_scheduled_resync_repeats_the_copy_of_the_certificate(self) -> None:
        resync = self.policies["resync-database-credentials"]["spec"]
        for name in (CERTIFICATE_COPY, MIGRATE_CERTIFICATE_COPY):
            turned = self.named("ConfigMap", name)
            self.assertEqual(turned["metadata"]["namespace"], "postgres")
            self.assertEqual(
                turned["metadata"]["labels"],
                resync["matchConstraints"]["objectSelector"]["matchLabels"],
            )
        copy = self.policies["copy-database-certificate"]["spec"]
        self.assertFalse(copy["evaluation"]["skipBackgroundRequests"])

    def test_a_pod_reads_the_new_certificate_long_before_the_old_one_expires(self) -> None:
        for login in (DIRECT, MIGRATE_DIRECT):
            certificate = self.named("DatabaseRole", login)["spec"]["clientCertificate"]
            self.assertTrue(certificate["enabled"])
            renew_before = hours(certificate["renewBefore"])
            self.assertGreater(renew_before, 24 * SWITCH)
            self.assertLessEqual(2 * renew_before, hours(certificate["duration"]), "CNPG's limit")


if __name__ == "__main__":
    unittest.main()
