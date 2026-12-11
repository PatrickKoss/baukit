from __future__ import annotations

import subprocess
import unittest
from pathlib import Path

import yaml
from helm_render import helm_template

CHART = Path(__file__).resolve().parents[1] / "deploy/chart/baukit-app"
IMAGES = CHART / "tests/images-values.yaml"
RELEASE = "canary-test"
NAMESPACE = "shop"
API = f"{RELEASE}-baukit-app-api"
SERVICE_MONITOR_API = "monitoring.coreos.com/v1/ServiceMonitor"
CANARY = (
    "canary.enabled=true",
    "route.enabled=true",
    "serviceMonitor.enabled=true",
    "product=shop",
    "deploymentEnvironment=production",
)


def render_raw(*settings: str) -> subprocess.CompletedProcess:
    command = [
        "helm",
        "template",
        RELEASE,
        str(CHART),
        "-f",
        str(IMAGES),
        "--namespace",
        NAMESPACE,
        "--api-versions",
        SERVICE_MONITOR_API,
    ]
    for setting in settings:
        command.extend(["--set", setting])
    return helm_template(*command)


def render(*settings: str) -> list[dict]:
    result = render_raw(*settings)
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    return [doc for doc in yaml.safe_load_all(result.stdout) if doc]


def find(docs: list[dict], kind: str, name: str | None = None) -> list[dict]:
    return [
        doc
        for doc in docs
        if doc["kind"] == kind and (name is None or doc["metadata"]["name"] == name)
    ]


def api_monitor_relabelings(docs: list[dict]) -> list[dict]:
    [monitor] = find(docs, "ServiceMonitor", API)
    return monitor["spec"]["endpoints"][0]["relabelings"]


class WorkloadSelectorTest(unittest.TestCase):
    def test_deployments_select_on_the_flagger_workload_label(self) -> None:
        docs = render("worker.enabled=true")
        for process in ["api", "worker"]:
            with self.subTest(process=process):
                name = f"{RELEASE}-baukit-app-{process}"
                [deployment] = find(docs, "Deployment", name)
                self.assertEqual(
                    deployment["spec"]["selector"]["matchLabels"]["baukit.dev/workload"], name
                )
                pod_labels = deployment["spec"]["template"]["metadata"]["labels"]
                self.assertEqual(pod_labels["baukit.dev/workload"], name)

    def test_services_leave_out_the_workload_label(self) -> None:
        for service in find(render(), "Service"):
            with self.subTest(service=service["metadata"]["name"]):
                self.assertNotIn("baukit.dev/workload", service["spec"]["selector"])


class CanaryTest(unittest.TestCase):
    def test_canary_is_opt_in(self) -> None:
        docs = render("route.enabled=true", "serviceMonitor.enabled=true")
        self.assertEqual(find(docs, "Canary"), [])
        self.assertEqual(find(docs, "MetricTemplate"), [])
        self.assertEqual(len(find(docs, "HTTPRoute")), 1)
        targets = [r["targetLabel"] for r in api_monitor_relabelings(docs)]
        self.assertNotIn("rollout", targets)

    def test_canary_gates_the_api_on_errors_and_p95(self) -> None:
        docs = render(*CANARY)
        [canary] = find(docs, "Canary", API)
        spec = canary["spec"]
        self.assertEqual(spec["provider"], "gatewayapi:v1")
        self.assertEqual(
            spec["targetRef"], {"apiVersion": "apps/v1", "kind": "Deployment", "name": API}
        )
        self.assertNotIn("autoscalerRef", spec)
        service = spec["service"]
        self.assertEqual(
            (service["name"], service["port"], service["targetPort"]), (API, 80, "http")
        )
        gates = {m["name"]: m for m in spec["analysis"]["metrics"]}
        self.assertEqual(set(gates), {"error-budget-burn", "error-percent", "p95-seconds"})
        self.assertEqual(gates["error-budget-burn"]["thresholdRange"], {"max": 14.4})
        self.assertEqual(gates["error-percent"]["thresholdRange"], {"max": 1})
        self.assertEqual(gates["p95-seconds"]["thresholdRange"], {"max": 0.5})
        for gate in gates.values():
            self.assertNotIn("namespace", gate["templateRef"])
            self.assertEqual(
                find(docs, "MetricTemplate", gate["templateRef"]["name"])[0]["kind"],
                "MetricTemplate",
            )

    def test_metric_templates_query_the_canary_through_the_tenant_proxy(self) -> None:
        templates = find(render(*CANARY), "MetricTemplate")
        self.assertEqual(len(templates), 3)
        for template in templates:
            with self.subTest(template=template["metadata"]["name"]):
                provider = template["spec"]["provider"]
                self.assertEqual(provider["type"], "prometheus")
                self.assertEqual(
                    provider["address"],
                    f"http://tenant-metrics-proxy.{NAMESPACE}.svc.cluster.local:8080",
                )
                query = template["spec"]["query"]
                self.assertIn(
                    'product="shop", service="shop-api", '
                    'environment="production", rollout="canary"',
                    query,
                )
                self.assertIn("[{{ interval }}]", query)
        [errors] = [t for t in templates if t["metadata"]["name"].endswith("-error-percent")]
        self.assertIn('status=~"5.."', errors["spec"]["query"])

    def test_burn_rate_divides_by_the_slo_availability_budget(self) -> None:
        def burn_query(docs: list[dict]) -> str:
            templates = find(docs, "MetricTemplate")
            [burn] = [t for t in templates if t["metadata"]["name"].endswith("-error-budget-burn")]
            return burn["spec"]["query"]

        self.assertIn(") / (1 - 0.999)", burn_query(render(*CANARY)))
        command = ["helm", "template", RELEASE, str(CHART), "-f", str(IMAGES)]
        for setting in CANARY:
            command.extend(["--set", setting])
        result = helm_template(*command, "--set-json", "slo.availability.objective=0.9995")
        self.assertEqual(result.returncode, 0, result.stderr)
        stricter = [doc for doc in yaml.safe_load_all(result.stdout) if doc]
        self.assertIn(") / (1 - 0.9995)", burn_query(stricter))

    def test_prometheus_address_can_point_outside_a_tenant(self) -> None:
        address = "http://kube-prometheus-stack-prometheus.observability.svc.cluster.local:9090"
        for template in find(
            render(*CANARY, f"canary.prometheusAddress={address}"), "MetricTemplate"
        ):
            self.assertEqual(template["spec"]["provider"]["address"], address)

    def test_autoscaled_canary_hands_the_hpa_to_flagger(self) -> None:
        [canary] = find(render(*CANARY, "autoscaling.enabled=true"), "Canary")
        self.assertEqual(canary["spec"]["autoscalerRef"]["name"], API)

    def test_flagger_owns_the_api_replicas(self) -> None:
        for settings in [
            CANARY,
            ("autoscaling.enabled=true",),
            (*CANARY, "autoscaling.enabled=true"),
        ]:
            with self.subTest(settings=settings):
                [deployment] = find(render(*settings), "Deployment", API)
                self.assertNotIn("replicas", deployment["spec"])

    def test_canary_refuses_replicas_it_would_ignore(self) -> None:
        result = render_raw(*CANARY, "api.replicas=2")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("canary.enabled ignores api.replicas", result.stderr)
        render(*CANARY, "api.replicas=2", "autoscaling.enabled=true")

    def test_plain_api_keeps_its_replicas(self) -> None:
        [deployment] = find(render("api.replicas=3"), "Deployment", API)
        self.assertEqual(deployment["spec"]["replicas"], 3)

    def test_service_monitor_labels_rollout_from_the_pod(self) -> None:
        rollout = [
            r for r in api_monitor_relabelings(render(*CANARY)) if r["targetLabel"] == "rollout"
        ]
        source = ["__meta_kubernetes_pod_label_baukit_dev_workload"]
        self.assertEqual(
            [(r["sourceLabels"], r["regex"], r["replacement"]) for r in rollout],
            [(source, ".+", "canary"), (source, ".+-primary", "primary")],
        )

    def test_flagger_gets_the_route_and_the_chart_renders_none(self) -> None:
        docs = render(
            *CANARY,
            "mcp.enabled=true",
            "mcp.resourceUrl=https://shop.example.com/mcp",
            "mcp.issuer=https://identity.example.com",
            "mcp.allowedHosts[0]=shop.example.com",
            "route.hosts[0].host=shop.example.com",
            "route.hosts[0].paths[0].path=/",
            "route.hosts[0].paths[0].pathType=Prefix",
            "route.hosts[0].paths[1].path=/exact",
            "route.hosts[0].paths[1].pathType=Exact",
        )
        self.assertEqual(find(docs, "HTTPRoute"), [])
        [canary] = find(docs, "Canary")
        service = canary["spec"]["service"]
        self.assertEqual(
            service["gatewayRefs"],
            [{"name": NAMESPACE, "namespace": "traefik", "sectionName": "api"}],
        )
        self.assertEqual(service["hosts"], ["shop.example.com"])
        self.assertEqual(
            [match["uri"] for match in service["match"]],
            [
                {"exact": "/mcp"},
                {"exact": "/.well-known/oauth-protected-resource"},
                {"exact": "/.well-known/oauth-protected-resource/mcp"},
                {"prefix": "/"},
                {"exact": "/exact"},
            ],
        )

    def test_canary_refuses_values_flagger_cannot_apply(self) -> None:
        for setting, message in [
            ("route.enabled=false", "canary.enabled needs route.enabled=true"),
            ("route.rateLimitMiddleware=limit", "cannot apply route.rateLimitMiddleware"),
        ]:
            with self.subTest(setting=setting):
                result = render_raw(*CANARY, setting)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)

    def test_step_weights_replace_the_linear_steps(self) -> None:
        [linear] = find(render(*CANARY), "Canary", API)
        self.assertEqual(
            (linear["spec"]["analysis"]["stepWeight"], linear["spec"]["analysis"]["maxWeight"]),
            (10, 50),
        )
        docs = render(*CANARY, "canary.analysis.stepWeights={1,5,10,25,50}")
        analysis = find(docs, "Canary", API)[0]["spec"]["analysis"]
        self.assertEqual(analysis["stepWeights"], [1, 5, 10, 25, 50])
        self.assertNotIn("stepWeight", analysis)
        self.assertNotIn("maxWeight", analysis)

    def test_schema_rejects_a_zero_step_weight(self) -> None:
        result = render_raw(*CANARY, "canary.analysis.stepWeight=0")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("stepWeight", result.stderr)


if __name__ == "__main__":
    unittest.main()
