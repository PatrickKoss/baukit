from __future__ import annotations

import json
import unittest
from pathlib import Path

import check_scrape_ports
import helm_yaml

PLATFORM = Path(__file__).resolve().parents[1]
POLICY_FILE = PLATFORM / "observability-stack/network-policy/observability/network-policy.yaml"
POOLER_MONITOR = PLATFORM / "postgres-cluster/pooler-podmonitor.yaml"
POOLER = PLATFORM / "postgres-cluster/pooler.yaml"
SCHEMA = json.loads(check_scrape_ports.CHART_SCHEMA.read_text())


def documents(path: Path) -> list[dict]:
    return helm_yaml.parse_documents(helm_yaml.split_documents(path.read_text()))


def in_namespace(objects: list[dict], namespace: str) -> list[dict]:
    for obj in objects:
        obj.setdefault("metadata", {}).setdefault("namespace", namespace)
    return objects


def shipped_policy() -> list[dict]:
    return documents(POLICY_FILE)


def policy_with_ports(ports: list[int], tenant_rule: bool = True) -> dict:
    egress: list[dict] = [
        {
            "to": [{"namespaceSelector": {}}],
            "ports": [{"protocol": "TCP", "port": port} for port in ports],
        }
    ]
    if tenant_rule:
        egress.append(
            {"to": [{"namespaceSelector": {"matchLabels": {"baukit.dev/tenant": "true"}}}]}
        )
    return {
        "kind": "NetworkPolicy",
        "metadata": {"name": "allow-prometheus", "namespace": "observability"},
        "spec": {"egress": egress},
    }


def redis_base(container_port: int) -> list[dict]:
    labels = {"app.kubernetes.io/name": "redis"}
    return [
        {
            "kind": "Deployment",
            "metadata": {"name": "redis", "namespace": "platform-redis"},
            "spec": {
                "template": {
                    "metadata": {"labels": labels},
                    "spec": {
                        "containers": [
                            {"ports": [{"name": "metrics", "containerPort": container_port}]}
                        ]
                    },
                }
            },
        },
        {
            "apiVersion": "monitoring.coreos.com/v1",
            "kind": "PodMonitor",
            "metadata": {"name": "redis", "namespace": "platform-redis"},
            "spec": {
                "selector": {"matchLabels": labels},
                "podMetricsEndpoints": [{"port": "metrics"}],
            },
        },
    ]


def keycloak_base() -> list[dict]:
    labels = {"app.kubernetes.io/name": "keycloak"}
    return [
        {
            "kind": "StatefulSet",
            "metadata": {"name": "keycloak", "namespace": "keycloak"},
            "spec": {
                "template": {
                    "metadata": {"labels": labels},
                    "spec": {
                        "containers": [{"ports": [{"name": "management", "containerPort": 9000}]}]
                    },
                }
            },
        },
        {
            "kind": "Service",
            "metadata": {"name": "keycloak-management", "namespace": "keycloak", "labels": labels},
            "spec": {
                "selector": labels,
                "ports": [{"name": "management", "port": 80, "targetPort": "management"}],
            },
        },
        {
            "kind": "ServiceMonitor",
            "metadata": {"name": "keycloak", "namespace": "keycloak"},
            "spec": {"selector": {"matchLabels": labels}, "endpoints": [{"port": "management"}]},
        },
    ]


class CheckScrapePortsTest(unittest.TestCase):
    def test_shipped_policy_admits_the_cnpg_pooler_metrics_port(self) -> None:
        pooler = in_namespace(documents(POOLER) + documents(POOLER_MONITOR), "postgres")
        rendered = {
            "base-observability-stack.yaml": shipped_policy(),
            "base-postgres-cluster.yaml": pooler,
        }

        self.assertEqual(check_scrape_ports.check(rendered, SCHEMA), [])

    def test_pooler_port_missing_from_the_policy_fails(self) -> None:
        pooler = in_namespace(documents(POOLER) + documents(POOLER_MONITOR), "postgres")
        rendered = {
            "base-obs.yaml": [policy_with_ports([9187])],
            "base-postgres-cluster.yaml": pooler,
        }

        errors = check_scrape_ports.check(rendered, SCHEMA)

        self.assertEqual(len(errors), 1)
        self.assertIn("postgres-cluster-pooler-rw scrapes postgres on port 9127", errors[0])

    def test_named_pod_port_resolves_through_the_workload(self) -> None:
        rendered = {
            "base-obs.yaml": [policy_with_ports([9121])],
            "base-redis.yaml": redis_base(9122),
        }

        errors = check_scrape_ports.check(rendered, SCHEMA)

        self.assertEqual(len(errors), 1)
        self.assertIn("port 9122", errors[0])

    def test_monitor_resolves_a_workload_of_another_base(self) -> None:
        deployment, monitor = redis_base(9122)
        rendered = {
            "base-obs.yaml": [policy_with_ports([9122]), deployment],
            "base-monitors.yaml": [monitor],
        }

        self.assertEqual(check_scrape_ports.check(rendered, SCHEMA), [])

    def test_service_monitor_scrapes_the_target_port_not_the_service_port(self) -> None:
        allowed = {
            "base-obs.yaml": [policy_with_ports([9000])],
            "base-keycloak.yaml": keycloak_base(),
        }
        blocked = {
            "base-obs.yaml": [policy_with_ports([80])],
            "base-keycloak.yaml": keycloak_base(),
        }

        self.assertEqual(check_scrape_ports.check(allowed, SCHEMA), [])
        self.assertIn("port 9000", check_scrape_ports.check(blocked, SCHEMA)[0])

    def test_unresolvable_port_name_fails(self) -> None:
        base = redis_base(9121)
        base[1]["spec"]["podMetricsEndpoints"] = [{"port": "exporter"}]
        rendered = {"base-obs.yaml": [policy_with_ports([9121])], "base-redis.yaml": base}

        errors = check_scrape_ports.check(rendered, SCHEMA)

        self.assertEqual(len(errors), 1)
        self.assertIn("names port exporter", errors[0])

    def test_chart_ops_port_range_needs_tenant_egress(self) -> None:
        rendered = {"base-obs.yaml": [policy_with_ports([9090], tenant_rule=False)]}

        errors = check_scrape_ports.check(rendered, SCHEMA)

        self.assertEqual(len(errors), 1)
        self.assertIn("baukit-app ops ports", errors[0])

    def test_missing_policy_fails(self) -> None:
        self.assertEqual(
            len(check_scrape_ports.check({"base-redis.yaml": redis_base(9121)}, SCHEMA)), 1
        )


if __name__ == "__main__":
    unittest.main()
