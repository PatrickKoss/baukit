from __future__ import annotations

import re
import unittest
from pathlib import Path

import yaml

PLATFORM = Path(__file__).resolve().parent.parent
ALERTS = PLATFORM.parent / "observability-platform/alerts"
RELEASES = PLATFORM / "observability-stack/kube-prometheus-stack.yaml"

LABEL_METRIC = re.compile(r"\bkube_(pod|namespace)_labels\{([^}]*)\}")
LABEL = re.compile(r"\b(label_\w+)")
CNPG_SELECTOR = re.compile(r"\b(baukit_cnpg_(?:cluster|database)_\w+)\{(\w+)")
ALLOWED = re.compile(r"(\w+)=\[([^\]]*)\]")


def values() -> dict:
    for document in yaml.safe_load_all(RELEASES.read_text()):
        found = (document or {}).get("spec", {}).get("values", {}).get("kube-state-metrics")
        if found:
            return found
    raise AssertionError(f"{RELEASES} configures no kube-state-metrics")


def expressions() -> str:
    groups = [
        group
        for path in sorted(ALERTS.glob("*.rules.yml"))
        for group in yaml.safe_load(path.read_text())["groups"]
    ]
    return "\n".join(str(rule["expr"]) for group in groups for rule in group["rules"])


def exported_labels(allowlist: list[str]) -> set[tuple[str, str]]:
    return {
        (resource.removesuffix("s"), "label_" + re.sub(r"\W", "_", label.strip()))
        for entry in allowlist
        for resource, labels in ALLOWED.findall(entry)
        for label in labels.split(",")
    }


def exported_selectors(resources: list[dict]) -> set[tuple[str, str]]:
    return {
        (f"{resource['metricNamePrefix']}_{metric['name']}", label)
        for resource in resources
        for metric in resource["metrics"]
        for label in metric["labelsFromPath"]
    }


class KubeStateMetricsTest(unittest.TestCase):
    def test_the_allowlist_exports_every_label_an_alert_selects_by(self) -> None:
        selected = {
            (resource, label)
            for resource, matchers in LABEL_METRIC.findall(expressions())
            for label in LABEL.findall(matchers)
        }
        self.assertNotEqual(selected, set())
        self.assertEqual(selected - exported_labels(values()["metricLabelsAllowlist"]), set())

    def test_the_configuration_exports_every_cnpg_label_an_alert_selects_by(self) -> None:
        selected = set(CNPG_SELECTOR.findall(expressions()))
        resources = values()["customResourceState"]["config"]["spec"]["resources"]
        self.assertNotEqual(selected, set())
        self.assertEqual(selected - exported_selectors(resources), set())

    def test_a_database_carries_the_labels_its_restore_proof_is_matched_by(self) -> None:
        resources = values()["customResourceState"]["config"]["spec"]["resources"]
        (database,) = [r for r in resources if r["groupVersionKind"]["kind"] == "Database"]
        (metric,) = database["metrics"]
        self.assertEqual(
            metric["labelsFromPath"],
            {
                "namespace": ["metadata", "namespace"],
                "cluster": ["spec", "cluster", "name"],
                "database": ["spec", "name"],
            },
        )
        (rule,) = [
            rule
            for rule in values()["rbac"]["extraRules"]
            if rule["apiGroups"] == ["postgresql.cnpg.io"]
        ]
        self.assertEqual(rule["resources"], ["clusters", "databases"])


if __name__ == "__main__":
    unittest.main()
