from __future__ import annotations

import unittest
from pathlib import Path

import yaml
from process_runner import run_process

CHART = Path(__file__).resolve().parents[1] / "deploy/chart/baukit-app"
IMAGES = CHART / "tests/images-values.yaml"


def pods(*settings: str) -> dict[str, dict]:
    command = ["helm", "template", "env-test", str(CHART), "-f", str(IMAGES)]
    for setting in [
        "worker.enabled=true",
        "seed.enabled=true",
        "maintenance.enabled=true",
        *settings,
    ]:
        command.extend(["--set", setting])
    result = run_process(command, capture_output=True, text=True, check=False)
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    found = {}
    for doc in yaml.safe_load_all(result.stdout):
        if doc and doc["kind"] in {"Deployment", "Job", "CronJob"}:
            workload = doc["spec"].get("jobTemplate", doc)
            spec = workload["spec"]["template"]["spec"]
            for container in spec["containers"]:
                found[container["name"]] = spec
    return found


def containers(*settings: str) -> dict[str, dict]:
    return {name: own(spec, name) for name, spec in pods(*settings).items()}


def own(spec: dict, name: str) -> dict:
    return next(c for c in spec["containers"] if c["name"] == name)


def secret_sources(spec: dict) -> list[dict]:
    volumes = [v for v in spec["volumes"] if v["name"] == "baukit-secrets"]
    return [source["secret"] for v in volumes for source in v["projected"]["sources"]]


def env(container: dict) -> dict[str, object]:
    return {e["name"]: e.get("value", e.get("valueFrom")) for e in container["env"]}


SECRETS_DIR = "/etc/baukit/secrets"


class SecretFilesTest(unittest.TestCase):
    SETTINGS = (
        "config.existingSecretRefs[0].name=runtime",
        "config.existingSecretRefs[1].name=extra",
        "config.existingSecretRefs[1].optional=true",
        "backing.postgres.mode=dedicated",
        "platform.receiverSecretRef.name=receiver",
        "platform.receiverSecretRef.previousKey=old",
    )

    @staticmethod
    def mapped(secret: str, **paths: str) -> dict:
        items = [{"key": key, "path": f"MINIMAL_API__{name}"} for key, name in paths.items()]
        return {"name": secret, "items": items}

    def test_every_process_mounts_its_secrets_and_gets_none_through_env(self) -> None:
        found = pods(*self.SETTINGS)
        self.assertEqual(set(found), {"api", "worker", "migrate", "seed", "maintenance"})
        for process, spec in found.items():
            with self.subTest(process=process):
                container = own(spec, process)
                self.assertNotIn("envFrom", container)
                self.assertFalse([e for e in container["env"] if "valueFrom" in e])
                self.assertEqual(env(container)["MINIMAL_API_SECRETS_DIR"], SECRETS_DIR)
                self.assertIn(
                    {"name": "baukit-secrets", "mountPath": SECRETS_DIR, "readOnly": True},
                    container["volumeMounts"],
                )
                self.assertEqual(
                    secret_sources(spec),
                    [
                        {"name": "runtime"},
                        {"name": "extra", "optional": True},
                        self.mapped("env-test-postgres-app", uri="DATABASE__URL"),
                        self.mapped(
                            "receiver",
                            **{"receiver-secret": "PLATFORM__RECEIVER_SECRET"},
                            old="PLATFORM__PREVIOUS_RECEIVER_SECRET",
                        ),
                    ],
                )

    def test_only_the_api_and_the_worker_mount_the_root_key_of_the_data_keys(self) -> None:
        current = {"current": "DATA_KEYS__ROOT_KEY"}
        previous = {"old": "DATA_KEYS__PREVIOUS_ROOT_KEY"}
        name = "dataKeys.rootKeySecretRef.name=data-keys"
        for settings, want in [
            ([name], self.mapped("data-keys", **current)),
            (
                [name, "dataKeys.rootKeySecretRef.previousKey=old"],
                self.mapped("data-keys", **current, **previous),
            ),
        ]:
            for process, spec in pods(*settings).items():
                with self.subTest(process=process, settings=settings):
                    expected = [want] if process in {"api", "worker"} else []
                    self.assertEqual(secret_sources(spec), expected)

    def test_a_process_without_secrets_mounts_nothing(self) -> None:
        for process, spec in pods().items():
            with self.subTest(process=process):
                self.assertEqual([v["name"] for v in spec["volumes"]], ["tmp"])
                self.assertNotIn("MINIMAL_API_SECRETS_DIR", env(own(spec, process)))

    CLIENT_CERTIFICATE = (
        "config.existingSecretRefs[0].name=runtime",
        "config.existingSecretRefs[1].name=redis-client",
        "config.existingSecretRefs[1].items[0].key=tls\\.crt",
        "config.existingSecretRefs[1].items[0].path=MINIMAL_API__LOGIN__CERT",
        "config.existingSecretRefs[1].items[1].key=ca\\.crt",
        "config.existingSecretRefs[1].items[1].path=redis-ca.crt",
    )

    def test_items_map_secret_keys_to_file_names_in_every_process(self) -> None:
        found = pods(*self.CLIENT_CERTIFICATE)
        self.assertEqual(set(found), {"api", "worker", "migrate", "seed", "maintenance"})
        for process, spec in found.items():
            with self.subTest(process=process):
                self.assertEqual(
                    secret_sources(spec),
                    [
                        {"name": "runtime"},
                        {
                            "name": "redis-client",
                            "items": [
                                {"key": "tls.crt", "path": "MINIMAL_API__LOGIN__CERT"},
                                {"key": "ca.crt", "path": "redis-ca.crt"},
                            ],
                        },
                    ],
                )

    def test_items_fail_with_env_delivery(self) -> None:
        with self.assertRaisesRegex(AssertionError, "redis-client has items"):
            pods(*self.CLIENT_CERTIFICATE, "config.secretDelivery=env")

    OWN_SECRET = (
        "config.existingSecretRefs[0].name=shared",
        *(
            f"{section}.existingSecretRefs[0].name=only-{process}"
            for process, section in {
                "api": "api",
                "worker": "worker",
                "migrate": "migration",
                "seed": "seed",
                "maintenance": "maintenance",
            }.items()
        ),
    )

    def test_a_process_gets_its_own_secret_and_no_other_process_does(self) -> None:
        for delivery in ("files", "env"):
            found = pods(*self.OWN_SECRET, f"config.secretDelivery={delivery}")
            self.assertEqual(set(found), {"api", "worker", "migrate", "seed", "maintenance"})
            for process, spec in found.items():
                with self.subTest(process=process, delivery=delivery):
                    want = [{"name": "shared"}, {"name": f"only-{process}"}]
                    refs = [e["secretRef"] for e in own(spec, process).get("envFrom", [])]
                    self.assertEqual(secret_sources(spec) or refs, want)
                    for other in set(found) - {process}:
                        self.assertNotIn(f"only-{other}", yaml.safe_dump(spec))

    def test_one_process_alone_gets_a_secret(self) -> None:
        for process, spec in pods("worker.existingSecretRefs[0].name=mail").items():
            with self.subTest(process=process):
                worker = process == "worker"
                self.assertEqual(secret_sources(spec), [{"name": "mail"}] if worker else [])
                self.assertEqual("MINIMAL_API_SECRETS_DIR" in env(own(spec, process)), worker)

    def test_the_schema_refuses_incomplete_items_and_paths_outside_the_directory(self) -> None:
        entry = "config.existingSecretRefs[0]"
        for item in (
            ("items[0].key=tls\\.crt",),
            ("items[0].key=tls\\.crt", "items[0].path=../escape"),
            ("items[0].key=tls\\.crt", "items[0].path=nested/file"),
            ("items[0].key=tls\\.crt", "items[0].path=a", "items[0].mode=420"),
        ):
            with self.subTest(item=item), self.assertRaisesRegex(AssertionError, "schema"):
                pods(f"{entry}.name=redis-client", *(f"{entry}.{part}" for part in item))

    def test_an_unknown_delivery_fails(self) -> None:
        with self.assertRaises(AssertionError):
            containers("config.secretDelivery=vault")


class EnvContractTest(unittest.TestCase):
    def test_prefix_derives_from_the_product(self) -> None:
        for process, container in containers("product=my-shop.app").items():
            with self.subTest(process=process):
                self.assertEqual(env(container)["MY_SHOP_APP_ENVIRONMENT"], "local")

    def test_explicit_prefix_wins(self) -> None:
        api = env(containers("config.envPrefix=shop")["api"])
        self.assertIn("SHOP_ENVIRONMENT", api)
        self.assertIn("SHOP__HTTP__PORT", api)

    def test_overrides_are_prefixed_and_normalized(self) -> None:
        found = containers("config.overrides.database__max-connections=7")
        for process, container in found.items():
            with self.subTest(process=process):
                self.assertEqual(env(container)["MINIMAL_API__DATABASE__MAX_CONNECTIONS"], "7")

    def test_listener_and_drain_values_follow_the_process(self) -> None:
        found = containers()
        api = env(found["api"])
        self.assertEqual(api["MINIMAL_API__HTTP__PORT"], "8080")
        self.assertEqual(api["MINIMAL_API__OPS__PORT"], "9090")
        worker = env(found["worker"])
        self.assertNotIn("MINIMAL_API__HTTP__PORT", worker)
        self.assertEqual(worker["MINIMAL_API__SHUTDOWN__DRAIN_TIMEOUT"], "40")
        for job in ["migrate", "seed"]:
            self.assertNotIn("MINIMAL_API__OPS__PORT", env(found[job]))

    def test_env_delivery_passes_secrets_only_as_references(self) -> None:
        found = containers(
            "config.secretDelivery=env",
            "config.existingSecretRefs[0].name=runtime",
            "platform.receiverSecretRef.name=receiver",
        )
        for process, container in found.items():
            with self.subTest(process=process):
                self.assertEqual(container["envFrom"], [{"secretRef": {"name": "runtime"}}])
        receiver = env(found["api"])["MINIMAL_API__PLATFORM__RECEIVER_SECRET"]
        self.assertEqual(receiver, {"secretKeyRef": {"name": "receiver", "key": "receiver-secret"}})
        self.assertNotIn("MINIMAL_API__PLATFORM__RECEIVER_SECRET", env(found["worker"]))

    def test_process_env_is_appended_after_the_chart_env(self) -> None:
        api = containers("api.env[0].name=EXTRA", "api.env[0].value=on")["api"]
        self.assertEqual(api["env"][-1], {"name": "EXTRA", "value": "on"})

    def test_environment_must_be_known(self) -> None:
        with self.assertRaises(AssertionError):
            containers("deploymentEnvironment=qa")


if __name__ == "__main__":
    unittest.main()
