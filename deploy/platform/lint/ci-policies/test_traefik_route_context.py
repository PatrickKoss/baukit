"""Run restrict-tenant-traefik-routes offline against the route context run_cluster_policies builds.

An IngressRoute-only render must pass although no IngressRouteTCP exists, and a host a platform
IngressRouteTCP serves must still fail the app's IngressRoute.
"""

from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

import yaml
from run_ci_policies import run_command
from run_cluster_policies import GATEWAY_CRDS, crd_documents, route_context

POLICY = (
    Path(__file__).resolve().parents[2]
    / "kyverno-policies/policies/restrict-tenant-traefik-routes.yaml"
)
TENANT = {"baukit.dev/tenant": "true"}
HOST = "app.example.test"


def crd(kind: str, plural: str) -> str:
    return yaml.safe_dump(
        {
            "apiVersion": "apiextensions.k8s.io/v1",
            "kind": "CustomResourceDefinition",
            "metadata": {"name": f"{plural}.traefik.io"},
            "spec": {
                "group": "traefik.io",
                "names": {"kind": kind, "plural": plural, "listKind": f"{kind}List"},
                "scope": "Namespaced",
                "versions": [
                    {
                        "name": "v1alpha1",
                        "served": True,
                        "storage": True,
                        "schema": {
                            "openAPIV3Schema": {
                                "type": "object",
                                "x-kubernetes-preserve-unknown-fields": True,
                            }
                        },
                    }
                ],
            },
        },
        sort_keys=False,
    )


CRDS = [
    crd("IngressRoute", "ingressroutes"),
    crd("IngressRouteTCP", "ingressroutetcps"),
    *crd_documents([GATEWAY_CRDS.read_text()])[0],
]


def route(kind: str, namespace: str, match: str) -> dict:
    return {
        "apiVersion": "traefik.io/v1alpha1",
        "kind": kind,
        "metadata": {"name": kind.lower(), "namespace": namespace},
        "spec": {"routes": [{"match": match}]},
    }


APP_ROUTE = route("IngressRoute", "product", f"Host(`{HOST}`)")
PLATFORM_TCP = route("IngressRouteTCP", "platform", f"HostSNI(`{HOST}`)")
PLATFORM_HTTP = {
    "apiVersion": "gateway.networking.k8s.io/v1",
    "kind": "HTTPRoute",
    "metadata": {"name": "httproute", "namespace": "platform"},
    "spec": {"hostnames": [HOST]},
}
NAMESPACES = {"product": TENANT, "platform": {}}


def context(*routes: dict) -> list[dict]:
    return route_context(list(routes), CRDS, NAMESPACES)


def apply(subject: dict, context: list[dict]) -> tuple[str, str]:
    values = {
        "apiVersion": "cli.kyverno.io/v1alpha1",
        "kind": "Values",
        "metadata": {"name": "namespaces"},
        "namespaceSelector": [
            {"name": name, "labels": labels} for name, labels in NAMESPACES.items()
        ],
    }
    document = {
        "apiVersion": "cli.kyverno.io/v1alpha1",
        "kind": "Context",
        "metadata": {"name": "render"},
        "spec": {"resources": context},
    }
    with tempfile.TemporaryDirectory() as work:
        paths = {
            name: Path(work) / f"{name}.yaml" for name in ("values", "context", "resource", "crds")
        }
        paths["crds"].write_text("---\n".join(CRDS))
        paths["values"].write_text(json.dumps(values))
        paths["context"].write_text(json.dumps(document))
        paths["resource"].write_text(json.dumps(subject))
        code, output = run_command(
            [
                "kyverno",
                "apply",
                str(POLICY),
                f"--resource={paths['resource']}",
                f"--crd-paths={paths['crds']}",
                f"--values-file={paths['values']}",
                f"--context-file={paths['context']}",
                "--policy-report",
            ]
        )
    if code not in (0, 1):
        raise AssertionError(output)
    report = yaml.safe_load(output[output.index("apiVersion:") :])
    results = report.get("results") or []
    failing = [r for r in results if r["result"] != "pass"]
    chosen = failing[0] if failing else results[0]
    return chosen["result"], chosen.get("message", "")


class TraefikRouteContextTest(unittest.TestCase):
    def test_ingressroute_only_render_errors_without_the_route_context(self) -> None:
        outcome, message = apply(APP_ROUTE, [APP_ROUTE])
        self.assertEqual(outcome, "error")
        self.assertIn("resource not found", message)

    def test_ingressroute_only_render_passes(self) -> None:
        self.assertEqual(apply(APP_ROUTE, context(APP_ROUTE)), ("pass", "success"))

    def test_host_claimed_by_a_platform_ingressroutetcp_fails(self) -> None:
        outcome, message = apply(APP_ROUTE, context(APP_ROUTE, PLATFORM_TCP))
        self.assertEqual(outcome, "fail")
        self.assertIn(f"Hosts {HOST} already belong to another namespace", message)

    def test_host_claimed_by_a_platform_httproute_fails(self) -> None:
        outcome, message = apply(APP_ROUTE, context(APP_ROUTE, PLATFORM_HTTP))
        self.assertEqual(outcome, "fail")
        self.assertIn(f"Hosts {HOST} already belong to another namespace", message)

    def test_platform_httproute_is_listed_as_foreign(self) -> None:
        namespaces = [
            obj["metadata"]["namespace"]
            for obj in context(PLATFORM_HTTP)
            if obj["kind"] == "HTTPRoute"
        ]
        self.assertEqual(namespaces, ["platform", ""])

    def test_tenant_routes_keep_their_namespace(self) -> None:
        listed = [
            obj
            for obj in context(APP_ROUTE)
            if obj["metadata"]["name"] == APP_ROUTE["metadata"]["name"]
        ]
        self.assertEqual(listed, [APP_ROUTE])

    def test_stand_ins_fill_only_missing_kinds(self) -> None:
        stand_ins = [
            obj["kind"]
            for obj in context(APP_ROUTE, PLATFORM_TCP)
            if obj["metadata"]["name"] == "empty-list"
        ]
        self.assertEqual(stand_ins, ["Ingress", "HTTPRoute"])

    def test_no_traefik_stand_in_without_the_crd(self) -> None:
        kinds = [obj["kind"] for obj in route_context([], [], NAMESPACES)]
        self.assertEqual(kinds, ["Ingress"])


if __name__ == "__main__":
    unittest.main()
