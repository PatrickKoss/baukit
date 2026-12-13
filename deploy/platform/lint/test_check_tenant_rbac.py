from __future__ import annotations

import contextlib
import io
import tempfile
import unittest
from pathlib import Path

import check_tenant_rbac as ctr

WIDGETS = {"example.com/widgets": ["create", "delete"]}


def cluster_role(label: str, verbs: list[str], *, resource: str = "widgets") -> str:
    return f"""apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: widgets-{label}
  labels:
    rbac.authorization.k8s.io/aggregate-to-{label}: "true"
rules:
  - apiGroups: [example.com]
    resources: [{resource}]
    verbs: {verbs}
"""


class TenantRbacTest(unittest.TestCase):
    def run_check(self, *documents: str, allowed: dict[str, list[str]]) -> tuple[int, str]:
        with tempfile.TemporaryDirectory() as directory:
            rendered = Path(directory) / "rendered"
            rendered.mkdir()
            (rendered / "chart-widgets.yaml").write_text("---\n".join(documents))
            allowlist = Path(directory) / "allowed.toml"
            entries = [f'"{resource}" = {verbs}' for resource, verbs in allowed.items()]
            allowlist.write_text("\n".join(["[writes]", *entries]) + "\n")
            output = io.StringIO()
            with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
                code = ctr.main(["--rendered", str(rendered), "--allowlist", str(allowlist)])
            return code, output.getvalue()

    def test_listed_rights_pass(self) -> None:
        for label in ("admin", "edit", "view"):
            with self.subTest(label=label):
                role = cluster_role(label, ["get", "list", "watch", "create", "delete"])
                code, output = self.run_check(role, allowed=WIDGETS)
                self.assertEqual(code, 0, output)

    def test_a_new_resource_fails(self) -> None:
        for label in ("admin", "edit", "view"):
            with self.subTest(label=label):
                role = cluster_role(label, ["patch"], resource="gadgets")
                code, output = self.run_check(
                    cluster_role("admin", ["create", "delete"]), role, allowed=WIDGETS
                )
                self.assertEqual(code, 1)
                self.assertIn(
                    f"tenants may patch example.com/gadgets through widgets-{label}"
                    " (chart-widgets.yaml)",
                    output,
                )

    def test_a_new_verb_fails(self) -> None:
        for verb in ("update", "*"):
            with self.subTest(verb=verb):
                role = cluster_role("edit", ["create", "delete", verb])
                code, output = self.run_check(role, allowed=WIDGETS)
                self.assertEqual(code, 1)
                self.assertIn(f"tenants may {verb} example.com/widgets", output)

    def test_a_right_no_chart_grants_fails(self) -> None:
        code, output = self.run_check(cluster_role("admin", ["create"]), allowed=WIDGETS)
        self.assertEqual(code, 1)
        self.assertIn("no rendered ClusterRole lets tenants delete example.com/widgets", output)

    def test_roles_that_tenants_do_not_get_and_read_rights_are_ignored(self) -> None:
        controller = cluster_role("admin", ["update"]).replace('"true"', '"false"')
        reader = cluster_role("admin", ["get", "list", "watch"], resource="gadgets")
        code, output = self.run_check(
            controller, reader, cluster_role("admin", ["create", "delete"]), allowed=WIDGETS
        )
        self.assertEqual(code, 0, output)

    def test_an_aggregated_role_that_aggregates_others_fails(self) -> None:
        role = cluster_role("admin", ["create", "delete"])
        role += "aggregationRule: {clusterRoleSelectors: []}\n"
        code, output = self.run_check(role, allowed=WIDGETS)
        self.assertEqual(code, 1)
        self.assertIn("aggregates other ClusterRoles", output)


if __name__ == "__main__":
    unittest.main()
