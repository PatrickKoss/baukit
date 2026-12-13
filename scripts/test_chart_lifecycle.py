from __future__ import annotations

import unittest
from pathlib import Path

import yaml
from helm_render import helm_template

CHART = Path(__file__).resolve().parents[1] / "deploy/chart/baukit-app"
ALL_OPTIONS = CHART / "tests/all-options-values.yaml"
RELEASE = "lifecycle-test"
NAMESPACE = "shop"
PREFIX = "CHART_OPTIONS"
FULLNAME = "chart-options"


def render(*settings: str) -> list[dict]:
    command = ["helm", "template", RELEASE, str(CHART), "-n", NAMESPACE, "-f", str(ALL_OPTIONS)]
    for setting in settings:
        command.extend(["--set", setting])
    result = helm_template(*command)
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    return [doc for doc in yaml.safe_load_all(result.stdout) if doc]


def by_kind(docs: list[dict], kind: str) -> dict[str, dict]:
    return {doc["metadata"]["name"]: doc for doc in docs if doc["kind"] == kind}


def deployment(docs: list[dict], process: str) -> dict:
    [found] = [
        doc
        for doc in docs
        if doc["kind"] == "Deployment"
        and doc["metadata"]["labels"]["baukit.dev/process"] == process
    ]
    return found


def container(workload: dict) -> dict:
    return workload["spec"]["template"]["spec"]["containers"][0]


def env(workload: dict) -> dict[str, str]:
    return {entry["name"]: entry.get("value") for entry in container(workload)["env"]}


class DrainBudgetTest(unittest.TestCase):
    def test_api_grace_leaves_drain_above_the_request_timeout(self) -> None:
        api = deployment(render(), "api")
        self.assertEqual(api["spec"]["template"]["spec"]["terminationGracePeriodSeconds"], 45)
        self.assertEqual(env(api)[f"{PREFIX}__SHUTDOWN__DRAIN_TIMEOUT"], "35")

    def test_api_drain_follows_grace_minus_pre_stop_and_slack(self) -> None:
        api = deployment(
            render("api.terminationGracePeriodSeconds=60", "api.preStopSleepSeconds=10"), "api"
        )
        self.assertEqual(env(api)[f"{PREFIX}__SHUTDOWN__DRAIN_TIMEOUT"], "45")

    def test_api_grace_that_leaves_no_drain_fails(self) -> None:
        for grace in ["10", "9"]:
            with self.subTest(grace=grace), self.assertRaisesRegex(AssertionError, "must exceed"):
                render(f"api.terminationGracePeriodSeconds={grace}", "api.preStopSleepSeconds=5")

    def test_worker_drains_until_fifteen_seconds_before_the_grace_ends(self) -> None:
        worker = deployment(render(), "worker")
        self.assertEqual(worker["spec"]["template"]["spec"]["terminationGracePeriodSeconds"], 60)
        self.assertEqual(container(worker)["lifecycle"]["preStop"], {"sleep": {"seconds": 5}})
        self.assertEqual(env(worker)[f"{PREFIX}__SHUTDOWN__DRAIN_TIMEOUT"], "40")

    def test_worker_without_ops_skips_the_pre_stop_sleep(self) -> None:
        worker = deployment(render("worker.ops.enabled=false"), "worker")
        self.assertNotIn("lifecycle", container(worker))
        self.assertNotIn(f"{PREFIX}__SHUTDOWN__DRAIN_TIMEOUT", env(worker))

    def test_worker_grace_without_room_for_the_reserve_is_rejected(self) -> None:
        with self.assertRaisesRegex(AssertionError, "terminationGracePeriodSeconds"):
            render("worker.terminationGracePeriodSeconds=15")

    def test_readiness_timeout_exceeds_the_two_second_check(self) -> None:
        docs = render()
        for process in ["api", "worker"]:
            with self.subTest(process=process):
                probe = container(deployment(docs, process))["readinessProbe"]
                self.assertEqual(probe["timeoutSeconds"], 4)


class WebLifecycleTest(unittest.TestCase):
    def test_web_sleeps_before_stop_and_has_a_startup_probe(self) -> None:
        web = deployment(render(), "web")
        self.assertEqual(web["spec"]["template"]["spec"]["terminationGracePeriodSeconds"], 30)
        nginx = container(web)
        self.assertEqual(nginx["lifecycle"]["preStop"], {"sleep": {"seconds": 5}})
        self.assertEqual(nginx["startupProbe"]["httpGet"], {"path": "/healthz", "port": "http"})

    def test_web_startup_probe_goes_only_with_the_liveness_probe(self) -> None:
        with self.assertRaisesRegex(AssertionError, "web.startupProbe.enabled=false needs"):
            render("web.startupProbe.enabled=false")
        web = deployment(
            render("web.startupProbe.enabled=false", "web.livenessProbe.enabled=false"), "web"
        )
        self.assertNotIn("startupProbe", container(web))

    def test_web_liveness_and_readiness_probes_differ(self) -> None:
        nginx = container(deployment(render(), "web"))
        self.assertEqual(nginx["livenessProbe"]["tcpSocket"], {"port": "http"})
        self.assertNotIn("httpGet", nginx["livenessProbe"])
        self.assertEqual(nginx["readinessProbe"]["httpGet"], {"path": "/healthz", "port": "http"})

    def test_web_pre_stop_must_stay_below_the_grace_period(self) -> None:
        with self.assertRaisesRegex(AssertionError, "web.preStopSleepSeconds"):
            render("web.preStopSleepSeconds=30")


class AutoscalingTest(unittest.TestCase):
    def test_hpa_keeps_two_pods_and_damps_scaling(self) -> None:
        [hpa] = by_kind(render("autoscaling.enabled=true"), "HorizontalPodAutoscaler").values()
        spec = hpa["spec"]
        self.assertEqual(spec["minReplicas"], 2)
        self.assertEqual(spec["behavior"]["scaleDown"], {"stabilizationWindowSeconds": 300})
        self.assertEqual(
            spec["behavior"]["scaleUp"]["policies"],
            [{"type": "Percent", "value": 100, "periodSeconds": 60}],
        )


class RouteTest(unittest.TestCase):
    def test_a_named_gateway_and_listeners_replace_the_defaults(self) -> None:
        docs = render(
            "route.enabled=true",
            "web.route.enabled=true",
            "route.parentRef.name=shop-gateway",
            "route.parentRef.sectionName=shop-api",
            "web.route.sectionName=shop-web",
        )
        routes = by_kind(docs, "HTTPRoute")
        self.assertEqual(
            {name: route["spec"]["parentRefs"] for name, route in routes.items()},
            {
                FULLNAME: [
                    {"name": "shop-gateway", "namespace": "traefik", "sectionName": "shop-api"}
                ],
                f"{FULLNAME}-web": [
                    {"name": "shop-gateway", "namespace": "traefik", "sectionName": "shop-web"}
                ],
            },
        )

    def test_routes_attach_to_their_listener_of_the_product_gateway_without_a_middleware(
        self,
    ) -> None:
        docs = render("route.enabled=true", "web.route.enabled=true")
        self.assertEqual(by_kind(docs, "Middleware"), {})
        routes = by_kind(docs, "HTTPRoute")
        listeners = {FULLNAME: "api", f"{FULLNAME}-web": "web"}
        self.assertEqual(set(routes), set(listeners))
        for name, route in routes.items():
            with self.subTest(route=name):
                spec = route["spec"]
                self.assertEqual(
                    spec["parentRefs"],
                    [{"name": NAMESPACE, "namespace": "traefik", "sectionName": listeners[name]}],
                )
                [rule] = spec["rules"]
                self.assertNotIn("filters", rule)
                self.assertNotIn("timeouts", rule)
                self.assertEqual(rule["backendRefs"], [{"name": name, "port": 80}])

    def test_the_rate_limit_runs_on_both_routes(self) -> None:
        docs = render(
            "route.enabled=true", "web.route.enabled=true", "route.rateLimitMiddleware=shop-limit"
        )
        limit = {"group": "traefik.io", "kind": "Middleware", "name": "shop-limit"}
        for name, route in by_kind(docs, "HTTPRoute").items():
            with self.subTest(route=name):
                [rule] = route["spec"]["rules"]
                self.assertEqual(rule["filters"], [{"type": "ExtensionRef", "extensionRef": limit}])

    def test_a_provider_qualified_middleware_name_is_refused(self) -> None:
        with self.assertRaisesRegex(AssertionError, "rateLimitMiddleware"):
            render("route.enabled=true", "route.rateLimitMiddleware=shop-limit@kubernetescrd")

    def test_hosts_with_different_paths_are_refused(self) -> None:
        with self.assertRaisesRegex(AssertionError, "must all list the same paths"):
            render(
                "route.enabled=true",
                "route.hosts[0].host=a.example.com",
                "route.hosts[0].paths[0].path=/a",
                "route.hosts[0].paths[0].pathType=Prefix",
                "route.hosts[1].host=b.example.com",
                "route.hosts[1].paths[0].path=/b",
                "route.hosts[1].paths[0].pathType=Prefix",
            )


class MaintenanceTest(unittest.TestCase):
    def test_the_schedule_runs_the_purge_binary_of_the_api_image_within_bounds(self) -> None:
        docs = render()
        [cron] = [
            doc
            for name, doc in by_kind(docs, "CronJob").items()
            if name == f"{FULLNAME}-maintenance"
        ]
        self.assertEqual(cron["spec"]["concurrencyPolicy"], "Forbid")
        self.assertEqual(cron["spec"]["timeZone"], "Etc/UTC")
        job = cron["spec"]["jobTemplate"]
        self.assertEqual(job["spec"]["activeDeadlineSeconds"], 1800)
        purge = container(job)
        self.assertEqual(purge["command"], ["/app/purge"])
        self.assertEqual(purge["image"], container(deployment(docs, "api"))["image"])

    def test_the_pod_may_reach_the_database(self) -> None:
        policies = [
            doc
            for doc in render("backing.postgres.mode=dedicated")
            if doc["kind"] == "NetworkPolicy"
            and doc["spec"]["podSelector"].get("matchLabels", {}).get("baukit.dev/process")
            == "maintenance"
        ]
        ports = {
            port["port"]
            for policy in policies
            for rule in policy["spec"].get("egress", [])
            for port in rule.get("ports", [])
        }
        self.assertIn(5432, ports)

    def test_a_release_with_a_worker_renders_no_schedule_by_default(self) -> None:
        docs = render("maintenance.enabled=false")
        self.assertNotIn(f"{FULLNAME}-maintenance", by_kind(docs, "CronJob"))


if __name__ == "__main__":
    unittest.main()
