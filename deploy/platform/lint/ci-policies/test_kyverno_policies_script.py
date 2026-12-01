"""Runs scripts/kyverno-policies.sh with the pinned tools in .tools, as validate.sh does."""

import tempfile
import unittest
from pathlib import Path

import run_cluster_policies as rcl
from test_run_cluster_policies import ALLOWLIST, POLICIES
from test_traefik_route_context import CRDS as TRAEFIK_CRDS

SCRIPT = rcl.REPO_ROOT / "scripts/kyverno-policies.sh"
TENANT_POLICY = "restrict-image-registries-tenants"
FOREIGN_IMAGE = "registry.invalid/evil/api"
BAD_VALUES = f"""\
api:
  image:
    repository: {FOREIGN_IMAGE}
    tag: 1.0.0
worker: {{image: {{tag: 1.0.0}}}}
migration: {{image: {{tag: 1.0.0}}}}
seed: {{image: {{tag: 1.0.0}}}}
web: {{image: {{tag: 1.0.0}}}}
"""
NO_NETPOL_VALUES = """\
api: {image: {tag: 1.0.0}}
worker: {image: {tag: 1.0.0}}
migration: {image: {tag: 1.0.0}}
seed: {image: {tag: 1.0.0}}
web: {image: {tag: 1.0.0}}
networkPolicy: {enabled: false}
"""


class ApplyModeTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.rendered = root / "rendered"
        self.rendered.mkdir()
        policies = [path.read_text() for path in sorted(POLICIES.glob("*.yaml"))]
        (self.rendered / "base-kyverno-policies.yaml").write_text(
            "\n---\n".join([*policies, ALLOWLIST + "    docker.io/\n"])
        )
        # The ci/ profiles run the Redis image from docker.io, which the overlays allow.
        # ci-all-options renders an IngressRoute, which kyverno parses only with its CRD.
        (self.rendered / "chart-traefik-crds.yaml").write_text("---\n".join(TRAEFIK_CRDS))
        self.bad_values = root / "bad.yaml"
        self.bad_values.write_text(BAD_VALUES)
        self.no_netpol_values = root / "no-netpol.yaml"
        self.no_netpol_values.write_text(NO_NETPOL_VALUES)
        self.report = root / "report.json"

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def apply(self, *extra: str) -> tuple[int, str]:
        return rcl.run_ci_policies.run_command(
            [
                "sh",
                str(SCRIPT),
                "apply",
                "--rendered",
                str(self.rendered),
                "--scope",
                "app",
                "--policy-report",
                str(self.report),
                *extra,
            ]
        )

    def test_every_profile_passes_the_cluster_policies(self) -> None:
        code, output = self.apply()
        self.assertEqual(code, 0, output)
        self.assertIn(f"{TENANT_POLICY:<36} Deny", output)
        self.assertIn('"app-default"', self.report.read_text())

    def test_bad_render_fails_a_tenant_policy(self) -> None:
        code, output = self.apply("--app-values", f"bad={self.bad_values}")
        self.assertEqual(code, 1, output)
        errors = [line for line in output.splitlines() if line.startswith("ERROR: app-bad: ")]
        self.assertEqual(len(errors), 1, output)
        self.assertIn(f"{TENANT_POLICY}: Deployment/{rcl.APP_NAMESPACE}/", errors[0])
        self.assertIn(FOREIGN_IMAGE, errors[0])

    def test_render_without_network_policies_fails_the_bundle_checks(self) -> None:
        code, output = self.apply("--app-values", f"no-netpol={self.no_netpol_values}")
        self.assertEqual(code, 1, output)
        errors = [
            line
            for line in output.splitlines()
            if line.startswith("ERROR: bundle-app-no-netpol: bundle-workload-netpol: ")
        ]
        self.assertTrue(errors, output)
        self.assertTrue(any("Deployment/product/" in line for line in errors), output)
        self.assertNotIn("ERROR: app-default", output)

    def test_unknown_mode_is_a_usage_error(self) -> None:
        code, output = rcl.run_ci_policies.run_command(["sh", str(SCRIPT), "lint"])
        self.assertEqual(code, 2, output)
        self.assertIn("usage:", output)


if __name__ == "__main__":
    unittest.main()
