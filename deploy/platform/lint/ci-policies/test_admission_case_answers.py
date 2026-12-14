"""Pin that each deny manifest of e2e/tests/admission breaks only the policy of its case.

Kyverno registers several webhooks and the API server returns the answer of one of them. A manifest
that breaks two policies therefore passes or fails the cluster test by chance.
"""

from __future__ import annotations

import json
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import run_ci_policies
import run_cluster_policies as cluster

CASES = cluster.PLATFORM / "e2e/tests/admission/cases"
POLICIES = cluster.PLATFORM / "kyverno-policies/policies"
ALLOWLIST = cluster.PLATFORM / "e2e/overlay/components/kyverno-policies/registry-allowlist.yaml"
TENANT = "e2e-tenant"
WORKERS = 4
BUILT_IN_GROUPS = {"", "apps", "autoscaling", "batch", "networking.k8s.io", "policy"}
BUILT_IN_GROUPS |= {"rbac.authorization.k8s.io"}
PLURALS = {"Canary": "canaries"}
# These compare with an Ingress of another namespace, which kyverno apply cannot list, so offline
# no policy rejects them. e2e/tests/admission does.
NEEDS_A_CLUSTER = {
    "restrict-tenant-http-routes/deny-ingress-host.yaml",
    "unique-ingress-host-and-path/deny.yaml",
}


def schemaless_crd(api_version: str, kind: str) -> str:
    group, _, version = api_version.rpartition("/")
    plural = PLURALS.get(kind, f"{kind.lower()}s")
    schema = {"type": "object", "x-kubernetes-preserve-unknown-fields": True}
    crd = {
        "apiVersion": "apiextensions.k8s.io/v1",
        "kind": "CustomResourceDefinition",
        "metadata": {"name": f"{plural}.{group}"},
        "spec": {
            "group": group,
            "names": {"kind": kind, "listKind": f"{kind}List", "plural": plural},
            "scope": "Namespaced",
            "versions": [
                {
                    "name": version,
                    "served": True,
                    "storage": True,
                    "schema": {"openAPIV3Schema": schema},
                }
            ],
        },
    }
    crd["spec"]["names"]["singular"] = kind.lower()
    return json.dumps(crd) + "\n"


def objects_in(paths: list[Path]) -> list[dict]:
    return [obj for path in paths for obj in cluster.parse_text(path.read_text())]


def cluster_inputs(manifests: list[Path]) -> cluster.Inputs:
    """The Deny policies and the objects that the setups of all cases leave in the cluster."""
    setup = objects_in(sorted(CASES.glob("*/setup.yaml")))
    policies = [
        policy
        for policy in objects_in(sorted(POLICIES.glob("*.yaml")))
        if cluster.policy_mode(policy) == "Deny"
        and cluster.name_of(policy) not in cluster.REGISTRY_POLICIES
    ]
    namespaces = {
        TENANT: cluster.tenant_labels(cluster.TENANT_COMPONENT),
        **{
            cluster.name_of(obj): obj["metadata"]["labels"]
            for obj in setup
            if obj["kind"] == "Namespace"
        },
    }
    kinds = {(obj["apiVersion"], obj["kind"]) for obj in [*setup, *objects_in(manifests)]}
    kinds |= {(version, kind) for kind, (version, _) in cluster.LISTED_ROUTE_KINDS.items()}
    crds = [
        schemaless_crd(version, kind)
        for version, kind in sorted(kinds)
        if version.rpartition("/")[0] not in BUILT_IN_GROUPS
    ]
    routes = [obj for obj in setup if obj["kind"] in cluster.ROUTE_KINDS]
    gateways = [obj for obj in setup if obj["kind"] == "Gateway"]
    network_policies = [obj for obj in setup if obj["kind"] == "NetworkPolicy"]
    context = [
        *objects_in([ALLOWLIST]),
        *gateways,
        *cluster.route_context(routes, [], namespaces),
        *cluster.sibling_context([cluster.Universe("setup", setup)]),
        *cluster.network_policy_context(network_policies),
    ]
    return cluster.Inputs([], policies, [], crds, namespaces, context)


class Admission:
    def __init__(self, work: Path, manifests: list[Path]) -> None:
        self.work = work
        self.paths = cluster.write_inputs(cluster_inputs(manifests), work)

    def denied_by(self, manifest: Path) -> set[str]:
        user = manifest.parent / "as"
        userinfo = (
            cluster.write_userinfo(user.read_text().strip(), self.work) if user.is_file() else None
        )
        command = cluster.apply_command(self.paths, None, manifest, userinfo)
        code, output = run_ci_policies.run_command(command)
        report = cluster.parse_report(output)
        if report is None:
            raise AssertionError(f"{manifest}: kyverno apply exited {code}:\n{output}")
        return {
            result["policy"]
            for result in report["results"]
            if result["result"] in ("fail", "error")
        }


class AdmissionCaseAnswersTest(unittest.TestCase):
    def test_only_the_policy_of_the_case_rejects_a_deny_manifest(self) -> None:
        manifests = [
            manifest
            for manifest in sorted(CASES.glob("*/deny*.yaml"))
            # A subresource request skips the policies for whole Pods, kyverno apply does not.
            if not (manifest.parent / "subresource").is_file()
        ]
        with tempfile.TemporaryDirectory() as work, ThreadPoolExecutor(WORKERS) as pool:
            answers = pool.map(Admission(Path(work), manifests).denied_by, manifests)
            for manifest, policies in zip(manifests, answers, strict=True):
                case = manifest.parent.name
                name = f"{case}/{manifest.name}"
                unseen = name in NEEDS_A_CLUSTER or case in cluster.REGISTRY_POLICIES
                with self.subTest(manifest=name):
                    self.assertEqual(policies, set() if unseen else {case})


if __name__ == "__main__":
    unittest.main()
