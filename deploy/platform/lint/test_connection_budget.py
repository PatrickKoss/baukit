"""The chart, the database component, the pooler and max_connections fit together.

Each test renders the real chart and reads the real manifests, so a larger pool, surge or replica
count on one side fails until the limit on the other side follows.
"""

from __future__ import annotations

import re
import sys
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path

import connection_budget
import helm_yaml
import yaml
from test_flux_tenancy import PLATFORM, TOOLS, objects, rendered, run

REPO = PLATFORM.parent.parent
CHART = REPO / "deploy/chart/baukit-app"
POOLER = PLATFORM / "postgres-cluster/pooler.yaml"
PASSWORD = "backing.postgres.passwordSecretRef.name=platform-db-shop-app"
CERTIFICATE = "backing.postgres.shared.clientCertificateSecretRef.name=platform-db-shop-direct"
MIGRATION = "backing.postgres.shared.migration.passwordSecretRef.name=platform-db-shop-migrate"
MIGRATION_CERTIFICATE = (
    "backing.postgres.shared.migration.passwordSecretRef.name=",
    "backing.postgres.shared.migration.clientCertificateSecretRef.name=platform-db-shop-migrate-direct",
)
SHARED = (
    "product=shop",
    "backing.postgres.mode=shared",
    "backing.postgres.shared.directUrlSecretRef.name=shop-db-direct",
    "worker.enabled=true",
    "migration.enabled=true",
    "autoscaling.enabled=true",
    PASSWORD,
    MIGRATION,
)
OLD_POOL = "config.overrides.DATABASE__MAX_CONNECTIONS=10"
API_PODS = 5


def chart(*settings: str) -> str:
    values = [part for setting in settings for part in ("--set", setting)]
    images = str(CHART / "tests/images-values.yaml")
    result = run(str(TOOLS / "helm"), "template", "shop", str(CHART), "-f", images, *values)
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    return result.stdout


def app(*settings: str) -> connection_budget.Release:
    return connection_budget.release(objects(chart(*SHARED, *settings)), api_listens=True)


def platform_limits(universe: str) -> connection_budget.Limits:
    return connection_budget.limits(
        rendered(PLATFORM / "lint" / universe), connection_budget.load(POOLER)
    )


PASSWORDS = platform_limits("tenant-database-universe")
CERTIFICATES = platform_limits("tenant-database-certificate-universe")


class ConnectionBudgetTest(unittest.TestCase):
    def assert_over(self, found: list[str], text: str) -> None:
        self.assertTrue(any(text in finding for finding in found), found)

    def test_every_state_of_a_default_product_fits(self) -> None:
        password, certificate = app(), app(CERTIFICATE)
        self.assertEqual(password.api.replicas + password.api.surge, API_PODS)
        for state, old, new, limit, needs in [
            ("password", password, password, PASSWORDS, (30, 0)),
            ("password with the component", password, password, CERTIFICATES, (30, 0)),
            ("password to certificate", password, certificate, CERTIFICATES, (30, 6)),
            ("certificate", certificate, certificate, CERTIFICATES, (30, 12)),
            ("certificate to password", certificate, password, CERTIFICATES, (30, 6)),
        ]:
            with self.subTest(state=state):
                self.assertEqual(connection_budget.findings(old, new, limit), [])
                need = connection_budget.demand(old, new, limit.pooled)
                self.assertEqual((need.total, need.certificate), needs)

    def test_the_limits_before_this_release_were_too_low(self) -> None:
        before = replace(
            PASSWORDS, database=25, password_logins=dict.fromkeys(PASSWORDS.password_logins, 25)
        )
        old_worker = app(OLD_POOL)
        found = connection_budget.findings(old_worker, old_worker, before)
        self.assert_over(found, "admits 25 connections, the product can open 40")
        found = connection_budget.findings(app(), app(), before)
        self.assert_over(found, "admits 25 connections, the product can open 30")

    def test_a_larger_pool_surge_or_replica_count_is_reported(self) -> None:
        for setting in [
            OLD_POOL,
            "worker.strategy.maxSurge=2,worker.replicas=2",
            "worker.replicas=2",
            "autoscaling.maxReplicas=5",
            "api.strategy.maxSurge=2",
        ]:
            with self.subTest(setting=setting):
                release = app(setting)
                found = connection_budget.findings(release, release, PASSWORDS)
                self.assert_over(found, "the database admits 30")

    def test_the_certificate_login_has_its_own_limit(self) -> None:
        release = app(CERTIFICATE, "worker.replicas=2", "autoscaling.maxReplicas=1")
        found = connection_budget.findings(release, release, CERTIFICATES)
        self.assert_over(found, "web_shop_direct admits 12 connections, 18 can use it")
        release = app(CERTIFICATE)
        found = connection_budget.findings(release, release, PASSWORDS)
        self.assert_over(found, "has no such login")

    def test_the_migration_job_needs_a_login_that_the_database_has(self) -> None:
        for name, release, limit, text in [
            (
                "login of the processes",
                app(MIGRATION_CERTIFICATE[0]),
                PASSWORDS,
                "logs in like the other processes",
            ),
            (
                "certificate without the component",
                app(*MIGRATION_CERTIFICATE),
                PASSWORDS,
                "the database has no such login",
            ),
            (
                "limit",
                app(),
                replace(PASSWORDS, migration_password_logins={"web_shop_migrate": 0}),
                "web_shop_migrate admits 0 connections, 1 can use it",
            ),
        ]:
            with self.subTest(case=name):
                self.assert_over(connection_budget.findings(release, release, limit), text)
        release = app(CERTIFICATE, *MIGRATION_CERTIFICATE)
        self.assertEqual(connection_budget.findings(release, release, CERTIFICATES), [])

    def test_a_migration_login_does_not_use_the_connections_of_the_processes(self) -> None:
        need = connection_budget.demand(app(), app(), PASSWORDS.pooled)
        self.assertEqual((need.total, need.password), (30, 29))

    def test_the_maintenance_job_takes_the_place_of_the_worker(self) -> None:
        worker = app(CERTIFICATE)
        job = app(CERTIFICATE, "worker.enabled=false", "maintenance.enabled=true")
        for state, old, new, needs in [
            ("job only", job, job, (19, 1)),
            ("worker to job", worker, job, (25, 7)),
            ("job to worker", job, worker, (25, 7)),
        ]:
            with self.subTest(state=state):
                self.assertEqual(connection_budget.findings(old, new, CERTIFICATES), [])
                need = connection_budget.demand(old, new, CERTIFICATES.pooled)
                self.assertEqual((need.total, need.certificate), needs)
        both = app("maintenance.enabled=true")
        self.assert_over(connection_budget.findings(both, both, PASSWORDS), "can open 31")

    def test_a_canary_runs_beside_the_primary_pods(self) -> None:
        canary = app("canary.enabled=true", "route.enabled=true", "serviceMonitor.enabled=true")
        self.assertEqual(canary.api.replicas + canary.api.surge, 9)

    def test_concurrency_leaves_the_runner_a_connection(self) -> None:
        release = app("config.overrides.WORKER__CONCURRENCY=5")
        self.assert_over(
            connection_budget.findings(release, release, PASSWORDS), "worker.concurrency 5"
        )

    def test_the_defaults_are_those_of_the_crates(self) -> None:
        for path, pattern, value in [
            (
                "baukit-config/src/database.rs",
                r"const DEFAULT_MAX_CONNECTIONS: u32 = (\d+);",
                connection_budget.DEFAULT_POOL,
            ),
            (
                "baukit-config/src/database.rs",
                r"const LISTENER_MAX_CONNECTIONS: u32 = (\d+);",
                connection_budget.LISTENER,
            ),
            (
                "baukit-ops/src/postgres_startup.rs",
                r"const MIGRATION_CONNECTIONS: u32 = (\d+);",
                connection_budget.MIGRATION,
            ),
            (
                "baukit-jobs/src/runner.rs",
                r"\n            concurrency: (\d+),",
                connection_budget.DEFAULT_WORKER_CONCURRENCY,
            ),
        ]:
            with self.subTest(path=path, pattern=pattern):
                found = re.findall(pattern, (REPO / "rust/crates" / path).read_text())
                self.assertEqual(found, [str(value)])

    def test_the_purge_program_opens_one_connection(self) -> None:
        purge = REPO / "templates/backend/backend/crates/__app__-bin/src/bin/purge.rs"
        found = re.findall(r"database\.max_connections = (\d+);", purge.read_text())
        self.assertEqual(found, [str(connection_budget.MAINTENANCE)])

    def test_the_command_exits_by_the_result(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            database = root / "database.yaml"
            database.write_text(
                yaml.safe_dump_all(rendered(PLATFORM / "lint/tenant-database-universe"))
            )
            for name, settings, code in [("fits", (), 0), ("over", (OLD_POOL,), 1)]:
                manifest = root / f"{name}.yaml"
                manifest.write_text(chart(*SHARED, *settings))
                result = helm_yaml.process_runner.run_process(
                    [
                        sys.executable,
                        str(PLATFORM / "lint/connection_budget.py"),
                        "--app",
                        str(manifest),
                        "--database",
                        str(database),
                        "--pooler",
                        str(POOLER),
                        "--api-listens",
                    ],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                with self.subTest(case=name):
                    self.assertEqual(result.returncode, code, result.stderr)


if __name__ == "__main__":
    unittest.main()
