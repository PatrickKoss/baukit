from __future__ import annotations

import unittest

from test_chart_canary import RELEASE, find, render
from test_chart_secret_volumes import ALL_OPTIONS
from test_chart_secret_volumes import render as render_result

SHARED = (
    "backing.postgres.mode=shared",
    "worker.enabled=true",
    "migration.enabled=true",
    "product=shop",
)
DIRECT = (*SHARED, "backing.postgres.shared.directUrlSecretRef.name=shop-db-direct")
PASSWORD_SECRET = "backing.postgres.passwordSecretRef.name=platform-db-shop-app"
CERTIFICATE = "backing.postgres.shared.clientCertificateSecretRef.name=platform-db-shop-direct"
PROCESSES = [("Deployment", "api"), ("Deployment", "worker"), ("Job", "migrate")]
URL = "SHOP__DATABASE__URL"
POOL = "SHOP__DATABASE__MAX_CONNECTIONS"
POOLER = {"cnpg.io/poolerName": "postgres-cluster-pooler-rw"}


def database_secret(docs: list[dict], kind: str, process: str) -> list[dict]:
    [workload] = find(docs, kind, f"{RELEASE}-baukit-app-{process}")
    return [
        {"name": source["secret"]["name"], "key": item["key"]}
        for volume in workload["spec"]["template"]["spec"]["volumes"]
        for source in volume.get("projected", {}).get("sources", [])
        for item in source["secret"].get("items", [])
        if item["path"] == URL
    ]


def login(docs: list[dict], kind: str, process: str) -> tuple[str | None, dict[str, str]]:
    """The login method of a process, and the Secret and key behind each of its login files."""
    [workload] = find(docs, kind, f"{RELEASE}-baukit-app-{process}")
    spec = workload["spec"]["template"]["spec"]
    env = {entry["name"]: entry.get("value") for entry in spec["containers"][0]["env"]}
    prefix = "SHOP__DATABASE__CREDENTIALS__"
    files = {
        item["path"].removeprefix(prefix): f"{source['secret']['name']}/{item['key']}"
        for volume in spec["volumes"]
        for source in volume.get("projected", {}).get("sources", [])
        for item in source.get("secret", {}).get("items", [])
        if item["path"].startswith(prefix)
    }
    return env.get(f"{prefix}METHOD"), files


def pools(docs: list[dict]) -> dict[str, list[str]]:
    """Every value of the pool size that a process gets through its environment."""
    return {
        process: [
            entry["value"]
            for entry in find(docs, kind, f"{RELEASE}-baukit-app-{process}")[0]["spec"]["template"][
                "spec"
            ]["containers"][0]["env"]
            if entry["name"] == POOL
        ]
        for kind, process in PROCESSES
    }


def pod_selectors(docs: list[dict], process: str) -> list[dict]:
    [policy] = find(docs, "NetworkPolicy", f"{RELEASE}-baukit-app-{process}-backing-egress")
    return [
        peer["podSelector"]["matchLabels"]
        for rule in policy["spec"]["egress"]
        for peer in rule["to"]
    ]


class SharedPostgresSplitTest(unittest.TestCase):
    def test_without_a_direct_url_every_process_may_use_the_pooler(self) -> None:
        docs = render(*SHARED)
        for kind, process in [("Deployment", "api"), ("Deployment", "worker"), ("Job", "migrate")]:
            with self.subTest(process=process):
                self.assertEqual(database_secret(docs, kind, process), [])
                self.assertIn(POOLER, pod_selectors(docs, process))

    def test_direct_url_moves_worker_and_migrations_off_the_pooler(self) -> None:
        docs = render(*DIRECT)
        expected = [{"name": "shop-db-direct", "key": "uri"}]
        for kind, process in [("Deployment", "worker"), ("Job", "migrate")]:
            with self.subTest(process=process):
                self.assertEqual(database_secret(docs, kind, process), expected)
                self.assertNotIn(POOLER, pod_selectors(docs, process))
                self.assertIn({"cnpg.io/cluster": "postgres-cluster"}, pod_selectors(docs, process))
        self.assertEqual(database_secret(docs, "Deployment", "api"), [])
        self.assertIn(POOLER, pod_selectors(docs, "api"))

    def test_only_a_worker_with_a_direct_connection_gets_a_smaller_pool(self) -> None:
        self.assertEqual(pools(render(*DIRECT)), {"api": [], "worker": ["5"], "migrate": []})
        for settings in (
            SHARED,
            (*SHARED, "backing.postgres.mode="),
            (*DIRECT, "backing.postgres.mode=dedicated"),
        ):
            with self.subTest(settings=settings):
                self.assertEqual(pools(render(*settings))["worker"], [])

    def test_a_pool_that_the_product_sets_wins_over_the_default(self) -> None:
        everywhere = pools(render(*DIRECT, "config.overrides.DATABASE__MAX_CONNECTIONS=8"))
        self.assertEqual(everywhere, {"api": ["8"], "worker": ["8"], "migrate": ["8"]})
        own = (f"worker.env[0].name={POOL}", "worker.env[0].value=3")
        self.assertEqual(pools(render(*DIRECT, *own))["worker"], [3])

    def test_password_secret_reaches_every_process_as_files(self) -> None:
        docs = render(*SHARED, PASSWORD_SECRET)
        for kind, process in PROCESSES:
            with self.subTest(process=process):
                [workload] = find(docs, kind, f"{RELEASE}-baukit-app-{process}")
                spec = workload["spec"]["template"]["spec"]
                [container] = spec["containers"]
                env = {entry["name"]: entry.get("value") for entry in container["env"]}
                self.assertEqual(env["SHOP__DATABASE__CREDENTIALS__METHOD"], "password")
                [mount] = [
                    mount
                    for mount in container["volumeMounts"]
                    if mount["mountPath"] == env["SHOP_SECRETS_DIR"]
                ]
                [volume] = [v for v in spec["volumes"] if v["name"] == mount["name"]]
                login = [
                    item
                    for source in volume["projected"]["sources"]
                    if source["secret"]["name"] == "platform-db-shop-app"
                    for item in source["secret"]["items"]
                ]
                self.assertEqual(
                    login,
                    [
                        {"key": "username", "path": "SHOP__DATABASE__CREDENTIALS__USERNAME"},
                        {"key": "password", "path": "SHOP__DATABASE__CREDENTIALS__PASSWORD"},
                    ],
                )

    def test_the_kubelet_reads_username_and_password_from_one_version_of_the_secret(self) -> None:
        for docs in (render(*SHARED, PASSWORD_SECRET), render(*DIRECT, PASSWORD_SECRET)):
            for kind, process in PROCESSES:
                [workload] = find(docs, kind, f"{RELEASE}-baukit-app-{process}")
                names = [
                    source["secret"]["name"]
                    for volume in workload["spec"]["template"]["spec"]["volumes"]
                    for source in volume.get("projected", {}).get("sources", [])
                    if "secret" in source
                ]
                with self.subTest(process=process, sources=names):
                    self.assertEqual(names.count("platform-db-shop-app"), 1)

    def test_the_volume_names_the_password_secret_for_the_kubelet_event(self) -> None:
        for secret, volume in [
            ("platform-db-shop-app", "baukit-secrets-platform-db-shop-app"),
            ("db.login", "baukit-secrets-db-login"),
            ("a" * 47 + "-" + "b" * 60, "baukit-secrets-" + "a" * 47),
        ]:
            with self.subTest(secret=secret):
                docs = render(*SHARED, f"backing.postgres.passwordSecretRef.name={secret}")
                [api] = find(docs, "Deployment", f"{RELEASE}-baukit-app-api")
                names = [v["name"] for v in api["spec"]["template"]["spec"]["volumes"]]
                self.assertIn(volume, names)

    def test_a_process_that_cannot_follow_the_password_does_not_render(self) -> None:
        for setting, reason in [
            ("config.secretDelivery=env", "needs config.secretDelivery files"),
            ("backing.postgres.mode=dedicated", "needs mode shared or empty"),
        ]:
            with self.subTest(setting=setting):
                result = render_result(ALL_OPTIONS, PASSWORD_SECRET, setting)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(reason, result.stderr)

    def test_the_certificate_replaces_the_password_only_on_direct_connections(self) -> None:
        certificate = (
            "client_certificate",
            {
                "USERNAME": "platform-db-shop-direct/username",
                "CERT": "platform-db-shop-direct/tls.crt",
                "KEY": "platform-db-shop-direct/tls.key",
            },
        )
        password = (
            "password",
            {
                "USERNAME": "platform-db-shop-app/username",
                "PASSWORD": "platform-db-shop-app/password",
            },
        )
        seed = ("seed.enabled=true", "deploymentEnvironment=local")
        for settings, api in [
            ((*DIRECT, *seed, PASSWORD_SECRET, CERTIFICATE), password),
            ((*DIRECT, *seed, CERTIFICATE), (None, {})),
        ]:
            docs = render(*settings)
            self.assertEqual(login(docs, "Deployment", "api"), api)
            for kind, process in [("Deployment", "worker"), ("Job", "migrate"), ("Job", "seed")]:
                with self.subTest(process=process, api=api[0]):
                    self.assertEqual(login(docs, kind, process), certificate)
                    [workload] = find(docs, kind, f"{RELEASE}-baukit-app-{process}")
                    volumes = workload["spec"]["template"]["spec"]["volumes"]
                    self.assertIn(
                        "baukit-secrets-platform-db-shop-direct", [v["name"] for v in volumes]
                    )

    def test_without_a_certificate_the_direct_processes_keep_the_password(self) -> None:
        docs = render(*DIRECT, PASSWORD_SECRET)
        api = login(docs, "Deployment", "api")
        self.assertEqual(api[0], "password")
        self.assertEqual(login(docs, "Deployment", "worker"), api)
        self.assertEqual(login(docs, "Job", "migrate"), api)

    def test_a_certificate_that_no_process_could_use_does_not_render(self) -> None:
        for settings, reason in [
            (SHARED, "needs mode shared and directUrlSecretRef"),
            (
                (*DIRECT, "backing.postgres.mode=dedicated"),
                "needs mode shared and directUrlSecretRef",
            ),
            ((*DIRECT, "config.secretDelivery=env"), "needs config.secretDelivery files"),
        ]:
            with self.subTest(reason=reason):
                result = render_result(ALL_OPTIONS, CERTIFICATE, *settings)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(reason, result.stderr)


MIGRATE = ("Job", "migrate")
APP = [("Deployment", "api"), ("Deployment", "worker"), ("Job", "seed")]
SEED = ("seed.enabled=true", "deploymentEnvironment=local")
MIGRATION_PASSWORD = "migration.passwordSecretRef.name=platform-db-shop-migrate"
MIGRATION_CERTIFICATE = "migration.clientCertificateSecretRef.name=platform-db-shop-migrate-direct"
MIGRATION_URL = "migration.urlSecretRef.name=shop-db-migrate"
DEDICATED = (*SHARED, *SEED, "backing.postgres.mode=dedicated")
APP_URL = "backing.postgres.dedicated.urlSecretRef.name=shop-db-app"
PASSWORD_LOGIN = (
    "password",
    {
        "USERNAME": "platform-db-shop-migrate/username",
        "PASSWORD": "platform-db-shop-migrate/password",
    },
)
CERTIFICATE_LOGIN = (
    "client_certificate",
    {
        "USERNAME": "platform-db-shop-migrate-direct/username",
        "CERT": "platform-db-shop-migrate-direct/tls.crt",
        "KEY": "platform-db-shop-migrate-direct/tls.key",
    },
)


def secrets(docs: list[dict], kind: str, process: str) -> set[str]:
    [workload] = find(docs, kind, f"{RELEASE}-baukit-app-{process}")
    return {
        source["secret"]["name"]
        for volume in workload["spec"]["template"]["spec"]["volumes"]
        for source in volume.get("projected", {}).get("sources", [])
        if "secret" in source
    }


class MigrationLoginTest(unittest.TestCase):
    def assert_only_the_migrate_job_changes(
        self, before: tuple[str, ...], settings: tuple[str, ...]
    ) -> list[dict]:
        old, new = render(*before), render(*before, *settings)
        migrate = f"{RELEASE}-baukit-app-migrate"

        def others(docs: list[dict]) -> list[dict]:
            return [doc for doc in docs if not doc["metadata"]["name"].startswith(migrate)]

        self.assertEqual(others(new), others(old))
        return new

    def test_only_the_migrate_job_gets_a_shared_migration_login(self) -> None:
        for app in ((PASSWORD_SECRET,), (PASSWORD_SECRET, CERTIFICATE)):
            for setting, expected in [
                (MIGRATION_PASSWORD, PASSWORD_LOGIN),
                (MIGRATION_CERTIFICATE, CERTIFICATE_LOGIN),
            ]:
                with self.subTest(app=app, setting=setting):
                    docs = self.assert_only_the_migrate_job_changes(
                        (*DIRECT, *SEED, *app), (f"backing.postgres.shared.{setting}",)
                    )
                    self.assertEqual(login(docs, *MIGRATE), expected)
                    self.assertEqual(
                        database_secret(docs, *MIGRATE), [{"name": "shop-db-direct", "key": "uri"}]
                    )
                    self.assertTrue(
                        secrets(docs, *MIGRATE).isdisjoint(
                            {"platform-db-shop-app", "platform-db-shop-direct"}
                        )
                    )

    def test_a_shared_migration_url_replaces_the_login_and_leaves_the_pooler(self) -> None:
        docs = self.assert_only_the_migrate_job_changes(
            (*SHARED, *SEED, PASSWORD_SECRET),
            (
                f"backing.postgres.shared.{MIGRATION_URL}",
                "backing.postgres.shared.migration.urlSecretRef.key=url",
            ),
        )
        self.assertEqual(login(docs, *MIGRATE), (None, {}))
        self.assertEqual(
            database_secret(docs, *MIGRATE), [{"name": "shop-db-migrate", "key": "url"}]
        )
        self.assertNotIn(POOLER, pod_selectors(docs, "migrate"))
        self.assertIn(POOLER, pod_selectors(docs, "worker"))

    def test_a_dedicated_app_url_leaves_the_owner_to_the_migrate_job(self) -> None:
        owner = [{"name": f"{RELEASE}-postgres-app", "key": "uri"}]
        docs = render(*DEDICATED)
        for process in (*APP, MIGRATE):
            self.assertEqual(database_secret(docs, *process), owner)
        for password, app_login in [((), None), ((PASSWORD_SECRET,), "password")]:
            docs = render(*DEDICATED, APP_URL, *password)
            for process in APP:
                with self.subTest(process=process, password=password):
                    self.assertEqual(
                        database_secret(docs, *process), [{"name": "shop-db-app", "key": "uri"}]
                    )
                    self.assertEqual(login(docs, *process)[0], app_login)
                    self.assertNotIn(owner[0]["name"], secrets(docs, *process))
            self.assertEqual(database_secret(docs, *MIGRATE), owner)
            self.assertEqual(login(docs, *MIGRATE), (None, {}))

    def test_a_dedicated_migration_login_reaches_only_the_migrate_job(self) -> None:
        for setting, expected in [
            (MIGRATION_PASSWORD, PASSWORD_LOGIN),
            (MIGRATION_CERTIFICATE, CERTIFICATE_LOGIN),
        ]:
            with self.subTest(setting=setting):
                docs = self.assert_only_the_migrate_job_changes(
                    (*DEDICATED, APP_URL),
                    tuple(f"backing.postgres.dedicated.{s}" for s in (MIGRATION_URL, setting)),
                )
                self.assertEqual(login(docs, *MIGRATE), expected)
                self.assertEqual(
                    database_secret(docs, *MIGRATE), [{"name": "shop-db-migrate", "key": "uri"}]
                )

    def test_a_migration_login_that_the_job_could_not_use_does_not_render(self) -> None:
        shared = f"backing.postgres.shared.{MIGRATION_PASSWORD}"
        dedicated = f"backing.postgres.dedicated.{MIGRATION_PASSWORD}"
        for settings, reason in [
            ((*SHARED, shared), "needs its urlSecretRef or shared.directUrlSecretRef"),
            ((*DEDICATED, shared), "needs mode shared"),
            ((*DIRECT, dedicated), "needs mode dedicated"),
            ((*DEDICATED, dedicated), "dedicated.migration needs its urlSecretRef"),
            ((*DIRECT, shared, "config.secretDelivery=env"), "needs config.secretDelivery files"),
            (
                (*DIRECT, shared, f"backing.postgres.shared.{MIGRATION_CERTIFICATE}"),
                "not both",
            ),
        ]:
            with self.subTest(reason=reason):
                result = render_result(ALL_OPTIONS, *settings)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(reason, result.stderr)


if __name__ == "__main__":
    unittest.main()
