"""What the keycloak-cluster-issuer component adds to the base, as the e2e overlay builds it."""

import unittest
from pathlib import Path

import helm_yaml
import yaml

PLATFORM = Path(__file__).resolve().parent.parent
KUSTOMIZE = PLATFORM.parent.parent / ".tools/bin/kustomize"
TOKEN_DIRECTORY = "/var/run/secrets/kubernetes.io/serviceaccount"
VOLUME = "cluster-identity"


def build(path: Path) -> list[dict]:
    result = helm_yaml.process_runner.run_process(
        [str(KUSTOMIZE), "build", str(path)], capture_output=True, text=True, check=True
    )
    return [item for item in yaml.safe_load_all(result.stdout) if item]


def identity(item: dict) -> tuple[str, str]:
    return item["kind"], item["metadata"]["name"]


class KeycloakClusterIssuerTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.base = {identity(item): item for item in build(PLATFORM / "keycloak")}
        overlay = build(PLATFORM / "e2e/overlay/components/keycloak")
        cls.overlay = {identity(item): item for item in overlay}
        cls.pod = cls.overlay["StatefulSet", "keycloak"]["spec"]["template"]["spec"]

    def test_it_adds_one_account_and_one_policy_and_no_role(self) -> None:
        added = {key for key in self.overlay.keys() - self.base.keys() if key[0] != "ConfigMap"}
        self.assertEqual(
            added,
            {("ServiceAccount", "keycloak"), ("NetworkPolicy", "allow-keycloak-issuer-egress")},
        )

    def test_egress_reaches_only_the_node_cidr_on_6443(self) -> None:
        spec = self.overlay["NetworkPolicy", "allow-keycloak-issuer-egress"]["spec"]
        self.assertEqual(
            spec,
            {
                "podSelector": {"matchLabels": {"app.kubernetes.io/name": "keycloak"}},
                "policyTypes": ["Egress"],
                "egress": [
                    {
                        "to": [{"ipBlock": {"cidr": "10.89.0.0/16"}}],
                        "ports": [{"protocol": "TCP", "port": 6443}],
                    }
                ],
            },
        )

    def test_only_the_server_container_gets_the_token(self) -> None:
        self.assertEqual(self.pod["serviceAccountName"], "keycloak")
        self.assertIs(self.pod["automountServiceAccountToken"], False)
        mounts = {
            container["name"]: mount
            for container in [*self.pod["initContainers"], *self.pod["containers"]]
            for mount in container["volumeMounts"]
            if mount["name"] == VOLUME
        }
        self.assertEqual(
            mounts,
            {"keycloak": {"name": VOLUME, "mountPath": TOKEN_DIRECTORY, "readOnly": True}},
        )
        [volume] = [item for item in self.pod["volumes"] if item["name"] == VOLUME]
        token = volume["projected"]["sources"][0]["serviceAccountToken"]
        self.assertEqual(token, {"path": "token", "expirationSeconds": 3600})

    def test_the_base_alone_mounts_no_token(self) -> None:
        pod = self.base["StatefulSet", "keycloak"]["spec"]["template"]["spec"]
        self.assertNotIn("serviceAccountName", pod)
        self.assertNotIn(VOLUME, [item["name"] for item in pod["volumes"]])


if __name__ == "__main__":
    unittest.main()
