from __future__ import annotations

import re
import unittest
from pathlib import Path

import helm_yaml
from check_monitor_order import kustomizations

PLATFORM = Path(__file__).resolve().parents[1]
RECONCILIATIONS = {
    "local": PLATFORM / "overlays/local/reconciliation.yaml",
    "baremetal": PLATFORM / "overlays/baremetal/reconciliation.yaml",
    "hetzner": PLATFORM / "overlays/hetzner/reconciliation.yaml",
    "e2e": PLATFORM / "e2e/overlay/reconciliation.yaml",
}
NEEDS_GATEWAY_API = ("kyverno-policies", "traefik", "flagger")


def load(path: Path) -> dict:
    return helm_yaml.parse_documents([path.read_text()])[0]


class GatewayApiTest(unittest.TestCase):
    def test_crds_come_from_a_pinned_commit(self) -> None:
        ref = load(PLATFORM / "gateway-api/git-repository.yaml")["spec"]["ref"]
        self.assertRegex(ref["tag"], r"^v\d+\.\d+\.\d+$")
        self.assertRegex(ref["commit"], r"^[0-9a-f]{40}$")

    def test_flux_never_deletes_the_crds(self) -> None:
        spec = load(PLATFORM / "gateway-api/crds.yaml")["spec"]
        self.assertEqual(spec["deletionPolicy"], "Orphan")
        self.assertEqual(
            spec["commonMetadata"]["annotations"],
            {"kustomize.toolkit.fluxcd.io/prune": "disabled"},
        )

    def test_crds_apply_after_the_baseline_and_before_their_users(self) -> None:
        for prefix, path in RECONCILIATIONS.items():
            specs = kustomizations(path)
            needs = {
                name: [entry["name"] for entry in spec.get("dependsOn") or []]
                for name, spec in specs.items()
            }
            crds = f"{prefix}-gateway-api"
            with self.subTest(overlay=prefix):
                self.assertEqual(needs[crds], [f"{prefix}-baseline"])
                for base in NEEDS_GATEWAY_API:
                    if f"{prefix}-{base}" in needs:
                        self.assertIn(crds, needs[f"{prefix}-{base}"])

    def test_platform_listeners_name_one_host(self) -> None:
        # A wildcard listener becomes a Host(**.domain) root router whose rule grows with every
        # product listener it excludes. Once longer than an IngressRoute rule, it takes that host
        # and answers 421.
        hostnames = [
            listener.get("hostname", "")
            for listener in load(PLATFORM / "traefik/gateway.yaml")["spec"]["listeners"]
        ]
        local = PLATFORM / "overlays/local/components/traefik/kustomization.yaml"
        for patch in load(local)["patches"]:
            if patch["target"].get("kind") == "Gateway":
                hostnames += re.findall(
                    r"path: /spec/listeners/\d+/hostname\s+value: (\S+)", patch["patch"]
                )
        self.assertGreater(len(hostnames), 1)
        for hostname in hostnames:
            with self.subTest(hostname=hostname):
                self.assertRegex(hostname, r"^[a-z0-9]([a-z0-9.-]*[a-z0-9])?$")

    def test_the_edge_retries_after_every_other_middleware(self) -> None:
        values = load(PLATFORM / "traefik/helm-release.yaml")["spec"]["values"]
        middlewares = values["ports"]["websecure"]["http"]["middlewares"]
        self.assertEqual(middlewares[-1], "traefik-default-retry@kubernetescrd")

    def test_traefik_metrics_keep_their_backend_across_a_route_edit(self) -> None:
        values = load(PLATFORM / "traefik/helm-release.yaml")["spec"]["values"]
        rules = values["metrics"]["prometheus"]["serviceMonitor"]["metricRelabelings"]
        route = "httproute-shop-my-svc-route-gw-traefik-platform-ep-websecure-0"
        for service, backend in {
            f"{route}-799bcbf0c2317c5d1c93-svc-shop-api-svc-0@kubernetesgateway": "shop-api-svc",
            f"{route}-6bf410c47a90e258b1eb-svc-shop-api-svc-1@kubernetesgateway": "shop-api-svc",
            "shop-shop-api-80@kubernetes": "shop-shop-api-80@kubernetes",
        }.items():
            with self.subTest(service=service):
                labels = {"service": "traefik-metrics", "exported_service": service}
                for rule in rules:
                    [source] = rule["sourceLabels"]
                    if match := re.fullmatch(rule["regex"], labels[source]):
                        labels[rule["targetLabel"]] = match[1]
                self.assertEqual(labels["backend"], backend)
                self.assertEqual(labels["exported_service"], service)


if __name__ == "__main__":
    unittest.main()
