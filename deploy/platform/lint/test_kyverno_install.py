from __future__ import annotations

import importlib.util
import re
import unittest
from pathlib import Path

import yaml

PLATFORM = Path(__file__).resolve().parent.parent
LINT = Path(__file__).resolve().parent
RELEASE = PLATFORM / "kyverno" / "helm-release.yaml"
POLICY_BASE = PLATFORM / "kyverno-policies"
DURATION = re.compile(r"^(\d+)m$")
SECONDS_PER_MINUTE = 60
SLOW_PULL_SECONDS = 300


def load_release() -> dict:
    spec = importlib.util.spec_from_file_location("helm_yaml", LINT / "helm_yaml.py")
    if spec is None or spec.loader is None:
        raise ImportError("helm_yaml.py")
    helm_yaml = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(helm_yaml)
    documents = helm_yaml.parse_documents(helm_yaml.split_documents(RELEASE.read_text()))
    return next(doc for doc in documents if doc and doc.get("kind") == "HelmRelease")


class KyvernoInstallTest(unittest.TestCase):
    def setUp(self) -> None:
        self.spec = load_release()["spec"]

    def test_the_base_installs_every_policy_file(self) -> None:
        listed = yaml.safe_load((POLICY_BASE / "kustomization.yaml").read_text())["resources"]
        policies = {f"policies/{path.name}" for path in POLICY_BASE.glob("policies/*.yaml")}
        self.assertNotEqual(policies, set())
        self.assertEqual(policies - set(listed), set())

    def test_failed_install_is_retried_without_uninstall(self) -> None:
        self.assertEqual(self.spec["install"]["strategy"]["name"], "RetryOnFailure")

    def test_webhook_cleanup_hooks_stay_enabled_for_real_uninstalls(self) -> None:
        self.assertFalse(self.spec.get("uninstall", {}).get("disableHooks", False))
        self.assertTrue(self.spec["values"].get("webhooksCleanup", {}).get("enabled", True))

    def test_background_scans_run_on_at_most_two_cores(self) -> None:
        controller = self.spec["values"]["reportsController"]
        env = {entry["name"]: entry.get("value") for entry in controller.get("extraEnvVars", [])}
        self.assertEqual(env.get("GOMAXPROCS"), "2")
        self.assertNotIn("cpu", controller["resources"]["limits"])

    def test_legacy_check_deadline_covers_a_slow_pull_and_fits_the_timeout(self) -> None:
        deadline = self.spec["values"]["upgrade"]["legacyPolicyCheck"]["activeDeadlineSeconds"]
        timeout = DURATION.match(self.spec["timeout"])
        self.assertIsNotNone(timeout)
        self.assertGreaterEqual(deadline, SLOW_PULL_SECONDS)
        self.assertLess(deadline, int(timeout.group(1)) * SECONDS_PER_MINUTE)


if __name__ == "__main__":
    unittest.main()
