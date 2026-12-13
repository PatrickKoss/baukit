"""Runs the bundle policies with kyverno apply over small renders, as run_cluster_policies does."""

from __future__ import annotations

import copy
import json
import re
import tempfile
import unittest
from pathlib import Path

import bundle_checks
from run_ci_policies import run_command
from run_cluster_policies import parse_report

NAMESPACE = "product"
LABELS = {"app.kubernetes.io/name": "shop", "app.kubernetes.io/component": "api"}


def deployment(replicas: int, labels: dict[str, str] | None = None) -> dict:
    labels = labels or LABELS
    return {
        "apiVersion": "apps/v1",
        "kind": "Deployment",
        "metadata": {"name": "api", "namespace": NAMESPACE},
        "spec": {
            "replicas": replicas,
            "selector": {"matchLabels": labels},
            "template": {
                "metadata": {"labels": labels},
                "spec": {"containers": [{"name": "api", "image": "ghcr.io/a/api:1"}]},
            },
        },
    }


def pdb(selector: dict) -> dict:
    return {
        "apiVersion": "policy/v1",
        "kind": "PodDisruptionBudget",
        "metadata": {"name": "api", "namespace": NAMESPACE},
        "spec": {"maxUnavailable": 1, "selector": selector},
    }


def netpol(name: str, pod_selector: dict, rules: bool) -> dict:
    spec: dict = {"podSelector": pod_selector, "policyTypes": ["Ingress", "Egress"]}
    if rules:
        spec["ingress"] = [{"ports": [{"port": 8080}]}]
    return {
        "apiVersion": "networking.k8s.io/v1",
        "kind": "NetworkPolicy",
        "metadata": {"name": name, "namespace": NAMESPACE},
        "spec": spec,
    }


def service(selector: dict[str, str]) -> dict:
    return {
        "apiVersion": "v1",
        "kind": "Service",
        "metadata": {"name": "api", "namespace": NAMESPACE},
        "spec": {"selector": selector, "ports": [{"port": 80}]},
    }


def hpa(target: str, max_replicas: int) -> dict:
    return {
        "apiVersion": "autoscaling/v2",
        "kind": "HorizontalPodAutoscaler",
        "metadata": {"name": "api", "namespace": NAMESPACE},
        "spec": {
            "scaleTargetRef": {"apiVersion": "apps/v1", "kind": "Deployment", "name": target},
            "minReplicas": 1,
            "maxReplicas": max_replicas,
        },
    }


ALLOW = netpol("api", {"matchLabels": LABELS}, rules=True)


def apply(
    objects: list[dict], extra_context: list[dict] | None = None
) -> dict[tuple[str, str], str]:
    """Map (policy, kind) to the result of every bundle policy row."""
    with tempfile.TemporaryDirectory() as work:
        resources = Path(work) / "resources.yaml"
        resources.write_text("".join(f"---\n{json.dumps(obj)}\n" for obj in objects))
        context = bundle_checks.write_context(
            [*objects, *(extra_context or [])], Path(work) / "context.json"
        )
        code, output = run_command(
            bundle_checks.apply_command(resources, context, bundle_checks.CNPG_CRDS)
        )
    report = parse_report(output)
    if report is None:
        raise AssertionError(f"kyverno apply exited {code} without a report:\n{output}")
    return {
        (result["policy"], result["resources"][0]["kind"]): result["result"]
        for result in report.get("results") or []
    }


class PdbTest(unittest.TestCase):
    def test_replicated_deployment_without_pdb_fails(self) -> None:
        results = apply([deployment(3), ALLOW])
        self.assertEqual(results[("bundle-pdb-for-replicated", "Deployment")], "fail")

    def test_replicated_deployment_with_pdb_passes(self) -> None:
        results = apply([deployment(3), ALLOW, pdb({"matchLabels": LABELS})])
        self.assertEqual(results[("bundle-pdb-for-replicated", "Deployment")], "pass")

    def test_pdb_matching_by_expression_passes(self) -> None:
        selector = {
            "matchExpressions": [
                {"key": "app.kubernetes.io/component", "operator": "In", "values": ["api"]},
                {"key": "app.kubernetes.io/name", "operator": "Exists"},
            ]
        }
        results = apply([deployment(3), ALLOW, pdb(selector)])
        self.assertEqual(results[("bundle-pdb-for-replicated", "Deployment")], "pass")

    def test_pdb_for_other_pods_fails(self) -> None:
        other = pdb({"matchLabels": {**LABELS, "app.kubernetes.io/component": "worker"}})
        results = apply([deployment(3), ALLOW, other])
        self.assertEqual(results[("bundle-pdb-for-replicated", "Deployment")], "fail")

    def test_single_replica_passes_without_pdb(self) -> None:
        results = apply([deployment(1), ALLOW])
        self.assertEqual(results[("bundle-pdb-for-replicated", "Deployment")], "pass")

    def test_autoscaled_single_replica_without_pdb_fails(self) -> None:
        results = apply([deployment(1), ALLOW, hpa("api", 4)])
        self.assertEqual(results[("bundle-pdb-for-replicated", "Deployment")], "fail")

    def test_stand_in_namespace_hides_it_from_namespaced_lists(self) -> None:
        # A PDB in namespace "" with an empty selector would select every pod if a list in the
        # release namespace returned it. The empty stand-ins rely on that never happening.
        foreign = {**pdb({}), "metadata": {"name": "foreign", "namespace": ""}}
        results = apply([deployment(3), ALLOW], extra_context=[foreign])
        self.assertEqual(results[("bundle-pdb-for-replicated", "Deployment")], "fail")


class NetworkPolicyTest(unittest.TestCase):
    def test_workload_with_allow_policy_passes(self) -> None:
        results = apply([deployment(1), ALLOW])
        self.assertEqual(results[("bundle-workload-netpol", "Deployment")], "pass")

    def test_workload_without_network_policy_fails(self) -> None:
        results = apply([deployment(1)])
        self.assertEqual(results[("bundle-workload-netpol", "Deployment")], "fail")

    def test_default_deny_alone_fails(self) -> None:
        results = apply([deployment(1), netpol("default-deny", {}, rules=False)])
        self.assertEqual(results[("bundle-workload-netpol", "Deployment")], "fail")

    def test_allow_policy_for_other_pods_fails(self) -> None:
        other = netpol("web", {"matchLabels": {"app.kubernetes.io/component": "web"}}, rules=True)
        results = apply([deployment(1), other])
        self.assertEqual(results[("bundle-workload-netpol", "Deployment")], "fail")


class SelectorTest(unittest.TestCase):
    def test_service_selecting_a_workload_passes(self) -> None:
        results = apply([deployment(1), ALLOW, service(LABELS)])
        self.assertEqual(results[("bundle-service-selector", "Service")], "pass")

    def test_service_selecting_nothing_fails(self) -> None:
        results = apply([deployment(1), ALLOW, service({"app.kubernetes.io/name": "typo"})])
        self.assertEqual(results[("bundle-service-selector", "Service")], "fail")

    def test_service_naming_a_cluster_passes_only_when_the_cluster_is_rendered(self) -> None:
        database = {
            "apiVersion": "postgresql.cnpg.io/v1",
            "kind": "Cluster",
            "metadata": {
                "name": "api-postgres",
                "namespace": "product",
                "annotations": {"baukit.dev/backup": "none", "baukit.dev/backup-reason": "test"},
            },
            "spec": {"instances": 1},
        }
        for cluster, expected in (("api-postgres", "pass"), ("typo", "fail")):
            with self.subTest(cluster=cluster):
                metrics = service({"cnpg.io/cluster": cluster, "cnpg.io/podRole": "instance"})
                results = apply([database, metrics])
                self.assertEqual(results[("bundle-service-selector", "Service")], expected)

    def test_service_without_selector_is_not_checked(self) -> None:
        headless = copy.deepcopy(service(LABELS))
        del headless["spec"]["selector"]
        results = apply([deployment(1), ALLOW, headless])
        self.assertEqual(results[("bundle-service-selector", "Service")], "skip")

    def test_hpa_targeting_a_workload_passes(self) -> None:
        results = apply([deployment(1), ALLOW, pdb({"matchLabels": LABELS}), hpa("api", 4)])
        self.assertEqual(results[("bundle-hpa-target", "HorizontalPodAutoscaler")], "pass")

    def test_hpa_targeting_a_missing_workload_fails(self) -> None:
        results = apply([deployment(1), ALLOW, hpa("gone", 4)])
        self.assertEqual(results[("bundle-hpa-target", "HorizontalPodAutoscaler")], "fail")


class StandInTest(unittest.TestCase):
    def test_every_listed_kind_has_a_stand_in(self) -> None:
        listed = re.compile(r'resource\.List\(\s*"([^"]+)",\s*"([^"]+)"')
        plurals = {
            plural
            for path in bundle_checks.BUNDLE_POLICIES.glob("*.yaml")
            for _, plural in listed.findall(path.read_text())
        }
        self.assertTrue(plurals)
        self.assertEqual(plurals - set(bundle_checks.LISTED_KINDS), set())

    def test_policy_files_are_named_after_their_policy(self) -> None:
        for path in bundle_checks.BUNDLE_POLICIES.glob("*.yaml"):
            self.assertIn(f"name: {path.stem}\n", path.read_text())


if __name__ == "__main__":
    unittest.main()
