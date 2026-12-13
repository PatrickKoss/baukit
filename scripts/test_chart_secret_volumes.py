"""Mounted secrets and tokens reach a running pod when they change."""

from __future__ import annotations

import unittest
from pathlib import Path

import yaml
from helm_render import helm_template

CHART = Path(__file__).resolve().parents[1] / "deploy/chart/baukit-app"
IMAGES = CHART / "tests/images-values.yaml"
ALL_OPTIONS = CHART / "tests/all-options-values.yaml"
PROFILES = [IMAGES, ALL_OPTIONS, *sorted(CHART.glob("ci/*.yaml"))]
WORKLOADS = {"Deployment", "StatefulSet", "Job"}
SECRET_SOURCES = {"secret", "serviceAccountToken"}
TOKEN = "baukit-serviceaccount-token"
AUDIENCE = "https://identity.example.com/realms/apps"


def render(values: Path, *settings: str):
    command = ["helm", "template", "secrets-test", str(CHART), "-f", str(values)]
    for setting in settings:
        command += ["--set", setting]
    return helm_template(*command)


def pods(values: Path, *settings: str) -> dict[str, dict]:
    result = render(values, *settings)
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    return {
        f"{doc['kind']}/{doc['metadata']['name']}": doc["spec"]["template"]["spec"]
        for doc in yaml.safe_load_all(result.stdout)
        if doc and doc["kind"] in WORKLOADS
    }


def secret_volumes(spec: dict) -> set[str]:
    return {
        volume["name"]
        for volume in spec.get("volumes") or []
        if "secret" in volume
        or any(
            SECRET_SOURCES & source.keys()
            for source in (volume.get("projected") or {}).get("sources", [])
        )
    }


def frozen_mounts(spec: dict) -> list[str]:
    """The kubelet never updates a subPath mount."""
    secrets = secret_volumes(spec)
    return [
        f"{container['name']}: {mount['mountPath']}"
        for container in [*spec.get("initContainers", []), *spec["containers"]]
        for mount in container.get("volumeMounts") or []
        if mount["name"] in secrets and ("subPath" in mount or "subPathExpr" in mount)
    ]


class SecretVolumeTest(unittest.TestCase):
    def test_no_secret_volume_is_mounted_with_a_sub_path(self) -> None:
        seen = set()
        for values in PROFILES:
            for workload, spec in pods(values).items():
                with self.subTest(profile=values.name, workload=workload):
                    seen |= secret_volumes(spec)
                    self.assertEqual(frozen_mounts(spec), [])
        self.assertLessEqual({"baukit-secrets", TOKEN}, seen)

    def test_the_check_finds_a_sub_path(self) -> None:
        found = pods(
            IMAGES,
            "api.volumes[0].name=certificate",
            "api.volumes[0].secret.secretName=certificate",
            "api.volumeMounts[0].name=certificate",
            "api.volumeMounts[0].mountPath=/certificate/tls.crt",
            "api.volumeMounts[0].subPath=tls.crt",
        )
        api = next(spec for workload, spec in found.items() if workload.endswith("-api"))
        self.assertEqual(frozen_mounts(api), ["api: /certificate/tls.crt"])


class ProjectedTokenTest(unittest.TestCase):
    ENABLED = (
        "worker.enabled=true",
        "seed.enabled=true",
        "serviceAccount.projectedToken.enabled=true",
        f"serviceAccount.projectedToken.audience={AUDIENCE}",
    )

    def test_no_token_by_default(self) -> None:
        for workload, spec in pods(IMAGES, "worker.enabled=true").items():
            with self.subTest(workload=workload):
                self.assertNotIn(TOKEN, secret_volumes(spec))

    def test_only_the_api_and_the_worker_get_the_token_without_automount(self) -> None:
        mounted = set()
        for workload, spec in pods(IMAGES, *self.ENABLED).items():
            self.assertIs(spec["automountServiceAccountToken"], False)
            if TOKEN not in secret_volumes(spec):
                continue
            [container] = spec["containers"]
            mounted.add(container["name"])
            with self.subTest(workload=workload):
                [volume] = [v for v in spec["volumes"] if v["name"] == TOKEN]
                self.assertEqual(
                    volume["projected"]["sources"],
                    [
                        {
                            "serviceAccountToken": {
                                "path": "token",
                                "audience": AUDIENCE,
                                "expirationSeconds": 3600,
                            }
                        }
                    ],
                )
                self.assertIn(
                    {
                        "name": TOKEN,
                        "mountPath": "/var/run/secrets/baukit/serviceaccount",
                        "readOnly": True,
                    },
                    container["volumeMounts"],
                )
        self.assertEqual(mounted, {"api", "worker"})

    def test_the_schema_refuses_a_missing_audience_and_a_long_or_short_lifetime(self) -> None:
        token = "serviceAccount.projectedToken"
        for settings, message in {
            (f"{token}.enabled=true",): "audience",
            (*self.ENABLED, f"{token}.expirationSeconds=599"): "expirationSeconds",
            (*self.ENABLED, f"{token}.expirationSeconds=3601"): "expirationSeconds",
        }.items():
            with self.subTest(settings=settings):
                result = render(IMAGES, *settings)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)

    def test_the_shortest_lifetime_renders(self) -> None:
        pods(IMAGES, *self.ENABLED, "serviceAccount.projectedToken.expirationSeconds=600")


if __name__ == "__main__":
    unittest.main()
