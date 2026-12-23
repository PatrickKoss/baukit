"""No login of the product's processes reaches the owner of the database."""

from __future__ import annotations

import copy
import sys
import tempfile
import unittest
from pathlib import Path

import database_roles
import helm_yaml
import yaml
from test_flux_tenancy import PLATFORM, by_kind, rendered

UNIVERSE = PLATFORM / "lint/tenant-database-certificate-universe"
SCHEMA = "web_shop_schema"


def role(name: str, *groups: str, login: bool = True) -> dict:
    return {
        "apiVersion": "postgresql.cnpg.io/v1",
        "kind": "DatabaseRole",
        "metadata": {"name": name.replace("_", "-"), "namespace": "postgres"},
        "spec": {
            "cluster": {"name": "postgres-cluster"},
            "name": name,
            "login": login,
            "inRoles": list(groups),
        },
    }


class DatabaseRolesTest(unittest.TestCase):
    def setUp(self) -> None:
        self.docs = copy.deepcopy(rendered(UNIVERSE))
        self.roles = {r["spec"]["name"]: r for r in by_kind(self.docs, "DatabaseRole")}

    def assert_finds(self, *texts: str) -> None:
        found = database_roles.findings(self.docs)
        self.assertEqual(len(found), len(texts), found)
        for text in texts:
            self.assertTrue(any(text in finding for finding in found), found)

    def test_the_components_pass(self) -> None:
        self.assert_finds()

    def test_one_owner_role_for_every_login_is_reported(self) -> None:
        [database] = by_kind(self.docs, "Database")
        database["spec"]["owner"] = "web_shop"
        self.assert_finds(
            *(
                f"login {name} can act as web_shop,"
                for name in ("web_shop_app_a", "web_shop_app_b", "web_shop_direct")
            )
        )

    def test_a_process_login_in_the_owner_role_is_reported(self) -> None:
        self.roles["web_shop_app_a"]["spec"]["inRoles"].append(SCHEMA)
        self.assert_finds(f"login web_shop_app_a can act as {SCHEMA}")

    def test_a_membership_through_another_role_is_reported(self) -> None:
        self.docs.append(role("reports", "auditors"))
        self.docs.append(role("auditors", SCHEMA, login=False))
        self.assert_finds(f"login reports can act as {SCHEMA}")

    def test_the_shared_group_must_not_join_the_owner(self) -> None:
        self.roles["shop_app"]["spec"]["inRoles"] = [SCHEMA]
        self.assert_finds("web_shop_app_a can", "web_shop_app_b can", "web_shop_direct can")

    def test_a_login_that_owns_the_database_is_reported(self) -> None:
        [database] = by_kind(self.docs, "Database")
        database["spec"]["owner"] = "web_shop_app_a"
        self.assert_finds(
            "login web_shop_app_a can act as web_shop_app_a",
            "migration login web_shop_migrate is no member",
            "migration login web_shop_migrate_direct is no member",
        )

    def test_a_migration_login_outside_the_owner_is_reported(self) -> None:
        self.roles["web_shop_migrate"]["spec"]["inRoles"].remove(SCHEMA)
        self.assert_finds(f"migration login web_shop_migrate is no member of {SCHEMA}")

    def test_a_group_that_two_environments_declare_is_reported(self) -> None:
        self.docs.append(role("shop_app", login=False))
        self.assert_finds("role shop_app has 2 DatabaseRoles")

    def test_a_database_with_the_name_of_a_group_is_reported(self) -> None:
        [database] = by_kind(self.docs, "Database")
        database["spec"]["permissions"]["connect"][0]["name"] = "web_shop"
        self.assert_finds("database web_shop has the name of a group")

    def test_the_command_exits_by_the_result(self) -> None:
        wrong = copy.deepcopy(self.docs)
        by_kind(wrong, "Database")[0]["spec"]["owner"] = "web_shop"
        with tempfile.TemporaryDirectory() as directory:
            for name, docs, code in [("right", self.docs, 0), ("wrong", wrong, 1), ("none", [], 2)]:
                manifest = Path(directory) / f"{name}.yaml"
                manifest.write_text(yaml.safe_dump_all(docs))
                result = helm_yaml.process_runner.run_process(
                    [sys.executable, str(PLATFORM / "lint/database_roles.py"), str(manifest)],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                with self.subTest(case=name):
                    self.assertEqual(result.returncode, code, result.stderr)


if __name__ == "__main__":
    unittest.main()
