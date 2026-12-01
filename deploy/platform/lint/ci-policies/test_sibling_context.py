"""Run require-pdb-for-replicated offline against the sibling context run_cluster_policies builds.

Offline, resource.List sees only the context file and errors on a kind with no object there (KY-0).
sibling_context puts every rendered HPA, PDB, Service and workload in the context with its
namespace, and an empty stand-in for a kind no render has. A namespaced list must then work with
only the stand-in, and an HPA from the same render must count towards replication (D4).
"""

from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

import yaml
from run_ci_policies import run_command
from run_cluster_policies import SIBLING_KINDS, Universe, sibling_context

POLICIES = Path(__file__).resolve().parents[2] / "kyverno-policies/policies"
POLICY = POLICIES / "require-pdb-for-replicated.yaml"
NAMESPACE = "product"
LABELS = {"app.kubernetes.io/name": "shop", "baukit.dev/process": "api"}


def deployment(replicas: int | None) -> dict:
    spec: dict = {
        "selector": {"matchLabels": LABELS},
        "template": {
            "metadata": {"labels": LABELS},
            "spec": {"containers": [{"name": "api", "image": "ghcr.io/example/shop:1.0.0"}]},
        },
    }
    if replicas is not None:
        spec["replicas"] = replicas
    return {
        "apiVersion": "apps/v1",
        "kind": "Deployment",
        "metadata": {"name": "shop-api", "namespace": NAMESPACE},
        "spec": spec,
    }


PDB = {
    "apiVersion": "policy/v1",
    "kind": "PodDisruptionBudget",
    "metadata": {"name": "shop-api", "namespace": NAMESPACE},
    "spec": {"maxUnavailable": 1, "selector": {"matchLabels": LABELS}},
}
HPA = {
    "apiVersion": "autoscaling/v2",
    "kind": "HorizontalPodAutoscaler",
    "metadata": {"name": "shop-api", "namespace": NAMESPACE},
    "spec": {
        "scaleTargetRef": {"apiVersion": "apps/v1", "kind": "Deployment", "name": "shop-api"},
        "minReplicas": 1,
        "maxReplicas": 4,
    },
}


def context(*objects: dict) -> list[dict]:
    return sibling_context([Universe("app-test", list(objects))])


def apply(subject: dict, resources: list[dict]) -> tuple[str, str]:
    values = {
        "apiVersion": "cli.kyverno.io/v1alpha1",
        "kind": "Values",
        "metadata": {"name": "namespaces"},
        "namespaceSelector": [{"name": NAMESPACE, "labels": {"baukit.dev/tenant": "true"}}],
    }
    document = {
        "apiVersion": "cli.kyverno.io/v1alpha1",
        "kind": "Context",
        "metadata": {"name": "render"},
        "spec": {"resources": resources},
    }
    with tempfile.TemporaryDirectory() as work:
        paths = {name: Path(work) / f"{name}.json" for name in ("values", "context", "resource")}
        paths["values"].write_text(json.dumps(values))
        paths["context"].write_text(json.dumps(document))
        paths["resource"].write_text(json.dumps(subject))
        code, output = run_command(
            [
                "kyverno",
                "apply",
                str(POLICY),
                f"--resource={paths['resource']}",
                f"--values-file={paths['values']}",
                f"--context-file={paths['context']}",
                "--policy-report",
            ]
        )
    if code not in (0, 1):
        raise AssertionError(output)
    report = yaml.safe_load(output[output.index("apiVersion:") :])
    (result,) = report.get("results") or []
    return result["result"], result.get("message", "")


class SiblingContextTest(unittest.TestCase):
    def test_list_errors_without_the_sibling_context(self) -> None:
        outcome, message = apply(deployment(3), [])
        self.assertEqual(outcome, "error")
        self.assertIn("resource not found", message)

    def test_replicated_deployment_with_its_pdb_passes(self) -> None:
        subject = deployment(3)
        self.assertEqual(apply(subject, context(subject, PDB))[0], "pass")

    def test_replicated_deployment_without_a_pdb_fails_on_stand_ins(self) -> None:
        subject = deployment(3)
        outcome, message = apply(subject, context(subject))
        self.assertEqual(outcome, "fail")
        self.assertIn("no PodDisruptionBudget", message)

    def test_single_replica_needs_no_pdb(self) -> None:
        subject = deployment(1)
        self.assertEqual(apply(subject, context(subject))[0], "pass")

    def test_hpa_from_the_render_makes_the_deployment_replicated(self) -> None:
        subject = deployment(None)
        self.assertEqual(apply(subject, context(subject))[0], "pass")
        outcome, _ = apply(subject, context(subject, HPA))
        self.assertEqual(outcome, "fail")
        self.assertEqual(apply(subject, context(subject, HPA, PDB))[0], "pass")

    def test_stand_ins_fill_only_missing_kinds(self) -> None:
        stand_ins = {
            obj["kind"]
            for obj in context(deployment(3), PDB)
            if obj["metadata"]["name"] == "empty-list"
        }
        self.assertEqual(stand_ins, set(SIBLING_KINDS) - {"Deployment", "PodDisruptionBudget"})

    def test_siblings_keep_their_namespace(self) -> None:
        listed = [obj for obj in context(PDB) if obj["kind"] == "PodDisruptionBudget"]
        self.assertEqual(listed, [PDB])


if __name__ == "__main__":
    unittest.main()
