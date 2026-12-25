from __future__ import annotations

import unittest
from pathlib import Path

import helm_yaml

PLATFORM = Path(__file__).resolve().parent.parent
KUSTOMIZE = PLATFORM.parent.parent / ".tools/bin/kustomize"
SVCLB_LABELS = {
    "svccontroller.k3s.cattle.io/svcname": "traefik",
    "svccontroller.k3s.cattle.io/svcnamespace": "traefik",
}


def documents(path: Path) -> list[dict]:
    result = helm_yaml.process_runner.run_process(
        [str(KUSTOMIZE), "build", str(path)], capture_output=True, text=True, check=True
    )
    return helm_yaml.parse_documents(helm_yaml.split_documents(result.stdout))


class TraefikServiceLbTest(unittest.TestCase):
    def test_the_service_gives_servicelb_no_node_port_to_forward_to(self) -> None:
        for overlay in sorted(PLATFORM.glob("overlays/*/components/traefik")):
            with self.subTest(overlay=overlay.parents[1].name):
                releases = [
                    document["spec"]["values"]["service"]["spec"]
                    for document in documents(overlay)
                    if document["kind"] == "HelmRelease"
                ]
                self.assertEqual(
                    releases,
                    [
                        {
                            "type": "LoadBalancer",
                            "externalTrafficPolicy": "Local",
                            "allocateLoadBalancerNodePorts": False,
                        }
                    ],
                )

    def test_every_overlay_denies_ingress_to_the_servicelb_pods_of_traefik(self) -> None:
        overlays = sorted(PLATFORM.glob("overlays/*/components/traefik"))
        self.assertTrue(overlays)
        for overlay in overlays:
            with self.subTest(overlay=overlay.parents[1].name):
                policies = [
                    document["spec"]
                    for document in documents(overlay)
                    if document["kind"] == "NetworkPolicy"
                    and document["metadata"]["namespace"] == "kube-system"
                ]
                self.assertEqual(
                    policies,
                    [{"podSelector": {"matchLabels": SVCLB_LABELS}, "policyTypes": ["Ingress"]}],
                )


if __name__ == "__main__":
    unittest.main()
