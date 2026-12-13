from __future__ import annotations

import re
import unittest
from pathlib import Path

import yaml
from test_flux_tenancy import by_kind, rendered

PLATFORM = Path(__file__).resolve().parent.parent
POSTGRES = PLATFORM / "postgres-cluster"
DATABASE_CONFIG = PLATFORM.parent.parent / "rust/crates/baukit-config/src/database.rs"
ROLE_TIMEOUTS = {
    "statement_timeout": "DEFAULT_STATEMENT_TIMEOUT",
    "lock_timeout": "DEFAULT_LOCK_TIMEOUT",
    "idle_in_transaction_session_timeout": "DEFAULT_IDLE_IN_TRANSACTION_SESSION_TIMEOUT",
}
KEYCLOAK_POOL_MAX = 10
TENANT_GROUP = "baukit_tenants"
CERTIFICATE_GROUP = "baukit_tenants_cert"
TENANT_CONNECTION_LIMIT = 25
MAX_CONNECTIONS = 150
TENANTS_IN_BUDGET = 5
KEYCLOAK_CONNECTION_LIMIT = 12
# One direct worker pod at the default pool, the migration Job and an operator psql.
MIGRATION_AND_OPERATOR_CONNECTIONS = 3
EXPECTED_PG_HBA = [
    f"hostssl samerole +{CERTIFICATE_GROUP} all cert",
    f"host all +{CERTIFICATE_GROUP} all reject",
    f"host samerole +{TENANT_GROUP} all scram-sha-256",
    f"host all +{TENANT_GROUP} all reject",
]


def documents(path: Path) -> list[dict]:
    return [doc for doc in yaml.safe_load_all(path.read_text()) if isinstance(doc, dict)]


class PostgresTenantIsolationTest(unittest.TestCase):
    def test_cluster_rejects_tenants_outside_their_database(self) -> None:
        (cluster,) = documents(POSTGRES / "cluster.yaml")
        self.assertEqual(cluster["spec"]["postgresql"]["pg_hba"], EXPECTED_PG_HBA)

    def test_tenant_groups_are_nologin_roles_in_the_base(self) -> None:
        roles = documents(POSTGRES / "tenant-group.yaml")
        self.assertEqual({role["kind"] for role in roles}, {"DatabaseRole"})
        self.assertEqual(
            [role["spec"]["name"] for role in roles], [TENANT_GROUP, CERTIFICATE_GROUP]
        )
        for role in roles:
            self.assertFalse(role["spec"]["login"])
            self.assertNotIn("inRoles", role["spec"])
        kustomization = yaml.safe_load((POSTGRES / "kustomization.yaml").read_text())
        self.assertIn("tenant-group.yaml", kustomization["resources"])

    def test_both_component_logins_join_the_group_and_the_role_that_owns_the_database(self) -> None:
        docs = rendered(PLATFORM / "lint/tenant-database-universe")
        (database,) = by_kind(docs, "Database")
        roles = {doc["spec"]["name"]: doc["spec"] for doc in by_kind(docs, "DatabaseRole")}
        name = database["spec"]["name"]
        self.assertEqual(database["spec"]["owner"], name)
        self.assertFalse(roles.pop(name)["login"])
        self.assertEqual(sorted(roles), [f"{name}_owner_a", f"{name}_owner_b"])
        for login in roles.values():
            self.assertTrue(login["login"])
            self.assertFalse(login["superuser"])
            self.assertEqual(sorted(login["inRoles"]), sorted([TENANT_GROUP, name]))
            self.assertEqual(login["connectionLimit"], TENANT_CONNECTION_LIMIT)

    def test_only_the_certificate_login_joins_the_certificate_group(self) -> None:
        docs = rendered(PLATFORM / "lint/tenant-database-certificate-universe")
        (database,) = by_kind(docs, "Database")
        name = database["spec"]["name"]
        roles = {doc["spec"]["name"]: doc["spec"] for doc in by_kind(docs, "DatabaseRole")}
        members = [r for r, spec in roles.items() if CERTIFICATE_GROUP in spec.get("inRoles", [])]
        self.assertEqual(members, [f"{name}_direct"])
        login = roles[f"{name}_direct"]
        self.assertEqual(sorted(login["inRoles"]), sorted([CERTIFICATE_GROUP, name]))
        self.assertTrue(login["login"])
        self.assertFalse(login["superuser"])
        self.assertTrue(login["disablePassword"])
        self.assertNotIn("password", login)
        self.assertNotIn("passwordSecret", login)

    def test_the_certificate_login_gets_what_the_pooler_leaves(self) -> None:
        docs = rendered(PLATFORM / "lint/tenant-database-certificate-universe")
        (login,) = [
            doc["spec"]
            for doc in by_kind(docs, "DatabaseRole")
            if doc["spec"]["name"].endswith("_direct")
        ]
        (pooler,) = documents(POSTGRES / "pooler.yaml")
        pooled = int(pooler["spec"]["pgbouncer"]["parameters"]["max_db_connections"])
        self.assertEqual(login["connectionLimit"], TENANT_CONNECTION_LIMIT - pooled)

    def test_two_logins_share_the_connections_of_one_tenant(self) -> None:
        (database,) = by_kind(rendered(PLATFORM / "lint/tenant-database-universe"), "Database")
        self.assertEqual(database["spec"]["connectionLimit"], TENANT_CONNECTION_LIMIT)

    def test_connection_budget_fits_max_connections(self) -> None:
        (cluster,) = documents(POSTGRES / "cluster.yaml")
        max_connections = int(cluster["spec"]["postgresql"]["parameters"]["max_connections"])
        self.assertEqual(max_connections, MAX_CONNECTIONS)
        self.assertLess(TENANTS_IN_BUDGET * TENANT_CONNECTION_LIMIT, max_connections)
        (pooler,) = documents(POSTGRES / "pooler.yaml")
        parameters = pooler["spec"]["pgbouncer"]["parameters"]
        self.assertEqual(pooler["spec"]["pgbouncer"]["poolMode"], "transaction")
        self.assertLess(int(parameters["max_db_connections"]), TENANT_CONNECTION_LIMIT)
        self.assertLessEqual(
            int(parameters["default_pool_size"]) + int(parameters["reserve_pool_size"]),
            int(parameters["max_db_connections"]),
        )

    def test_owner_limit_leaves_room_for_a_direct_worker(self) -> None:
        (pooler,) = documents(POSTGRES / "pooler.yaml")
        pooled = int(pooler["spec"]["pgbouncer"]["parameters"]["max_db_connections"])
        direct = TENANT_CONNECTION_LIMIT - pooled
        self.assertGreaterEqual(
            direct, config_max_connections() + MIGRATION_AND_OPERATOR_CONNECTIONS
        )

    def test_bootstrap_owner_gets_the_tenant_limit_and_config_timeouts(self) -> None:
        (cluster,) = documents(POSTGRES / "cluster.yaml")
        initdb = cluster["spec"]["bootstrap"]["initdb"]
        owner = initdb["owner"]
        expected = [f"ALTER ROLE {owner} CONNECTION LIMIT {TENANT_CONNECTION_LIMIT}"] + [
            f"ALTER ROLE {owner} SET {name} = '{seconds}s'"
            for name, seconds in config_timeouts().items()
        ]
        self.assertEqual(initdb["postInitApplicationSQL"], expected)

    def test_component_documents_the_same_database_timeouts(self) -> None:
        readme = (PLATFORM / "components/tenant-database/README.md").read_text()
        for name, seconds in config_timeouts().items():
            self.assertIn(f"ALTER DATABASE shop SET {name} = '{seconds}s'", readme)

    def test_pooler_timeouts_sit_above_the_role_timeouts(self) -> None:
        (pooler,) = documents(POSTGRES / "pooler.yaml")
        parameters = pooler["spec"]["pgbouncer"]["parameters"]
        timeouts = config_timeouts()
        self.assertGreater(int(parameters["query_timeout"]), timeouts["statement_timeout"])
        self.assertEqual(
            int(parameters["idle_transaction_timeout"]),
            timeouts["idle_in_transaction_session_timeout"],
        )
        self.assertIn("options", parameters["ignore_startup_parameters"].split(","))

    def test_keycloak_owner_is_capped_above_its_pool(self) -> None:
        documents_by_kind = {
            doc["kind"]: doc for doc in documents(PLATFORM / "keycloak/database.yaml")
        }
        limit = documents_by_kind["DatabaseRole"]["spec"]["connectionLimit"]
        self.assertEqual(limit, KEYCLOAK_CONNECTION_LIMIT)
        self.assertGreater(limit, KEYCLOAK_POOL_MAX)
        self.assertLess(
            TENANTS_IN_BUDGET * TENANT_CONNECTION_LIMIT + KEYCLOAK_CONNECTION_LIMIT, MAX_CONNECTIONS
        )


def config_timeouts() -> dict[str, int]:
    source = DATABASE_CONFIG.read_text()
    found = {}
    for setting, constant in ROLE_TIMEOUTS.items():
        match = re.search(rf"const {constant}: Duration = Duration::from_secs\((\d+)\);", source)
        if match is None:
            raise AssertionError(f"{constant} not found in {DATABASE_CONFIG}")
        found[setting] = int(match.group(1))
    return found


def config_max_connections() -> int:
    match = re.search(r"const DEFAULT_MAX_CONNECTIONS: u32 = (\d+);", DATABASE_CONFIG.read_text())
    if match is None:
        raise AssertionError(f"DEFAULT_MAX_CONNECTIONS not found in {DATABASE_CONFIG}")
    return int(match.group(1))


if __name__ == "__main__":
    unittest.main()
