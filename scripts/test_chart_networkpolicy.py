from __future__ import annotations

import unittest
from pathlib import Path

import yaml
from helm_render import helm_template

CHART = Path(__file__).resolve().parents[1] / "deploy/chart/baukit-app"
ALL_OPTIONS = CHART / "tests/all-options-values.yaml"
TRAEFIK_RELEASE = Path(__file__).resolve().parents[1] / "deploy/platform/traefik/helm-release.yaml"
RELEASE = "netpol-test"
MIGRATE_JOB_HOOK_WEIGHT = -5
TRAEFIK_PEER = {
    "namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "traefik"}},
    "podSelector": {
        "matchLabels": {
            "app.kubernetes.io/name": "traefik",
            "app.kubernetes.io/instance": "traefik-traefik",
        }
    },
}
PROMETHEUS_PEER = {
    "namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "observability"}},
    "podSelector": {"matchLabels": {"app.kubernetes.io/name": "prometheus"}},
}


def render_policies(*args: str) -> dict[str, dict]:
    result = helm_template("helm", "template", RELEASE, str(CHART), "-f", str(ALL_OPTIONS), *args)
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    return {
        doc["metadata"]["name"].removeprefix("chart-options-"): doc
        for doc in yaml.safe_load_all(result.stdout)
        if doc and doc["kind"] == "NetworkPolicy"
    }


def render(*args: str) -> dict[str, dict]:
    return {name: policy["spec"] for name, policy in render_policies(*args).items()}


def hook_of(policy: dict) -> dict[str, str]:
    return {
        key.removeprefix("helm.sh/"): value
        for key, value in policy["metadata"].get("annotations", {}).items()
        if key.startswith("helm.sh/hook")
    }


def process_of(spec: dict) -> str | None:
    return spec["podSelector"]["matchLabels"].get("baukit.dev/process")


class NetworkPolicyTest(unittest.TestCase):
    def test_default_deny_selects_every_process(self) -> None:
        deny = render()["default-deny"]
        self.assertEqual(deny["policyTypes"], ["Ingress", "Egress"])
        self.assertNotIn("ingress", deny)
        self.assertNotIn("egress", deny)
        self.assertIsNone(process_of(deny))

    def test_traefik_base_reaches_api_and_web_by_default(self) -> None:
        policies = render()
        for name, process, port in [("api-ingress", "api", 8080), ("web-ingress", "web", 8080)]:
            with self.subTest(policy=name):
                spec = policies[name]
                self.assertEqual(process_of(spec), process)
                [rule] = spec["ingress"]
                self.assertEqual(rule["from"], [TRAEFIK_PEER])
                self.assertEqual(rule["ports"], [{"port": port, "protocol": "TCP"}])

    def test_traefik_peer_matches_the_platform_base(self) -> None:
        release = yaml.safe_load(TRAEFIK_RELEASE.read_text())
        namespace = release["metadata"]["namespace"]
        name = release["metadata"]["name"]
        selectors = TRAEFIK_PEER["namespaceSelector"]["matchLabels"]
        self.assertEqual(selectors["kubernetes.io/metadata.name"], namespace)
        pods = TRAEFIK_PEER["podSelector"]["matchLabels"]
        self.assertEqual(pods["app.kubernetes.io/instance"], f"{name}-{namespace}")

    def test_prometheus_reaches_only_ops_ports(self) -> None:
        policies = render()
        for name, process in [("api-ops-ingress", "api"), ("worker-ops-ingress", "worker")]:
            with self.subTest(policy=name):
                spec = policies[name]
                self.assertEqual(process_of(spec), process)
                [rule] = spec["ingress"]
                self.assertEqual(rule["from"], [PROMETHEUS_PEER])
                self.assertEqual(rule["ports"], [{"port": 9090, "protocol": "TCP"}])

    def test_process_rules_select_only_their_process(self) -> None:
        policies = render()
        expected = {
            "api-additional-ingress": "api",
            "api-egress": "api",
            "worker-additional-ingress": "worker",
            "worker-egress": "worker",
            "migrate-egress": "migrate",
            "seed-egress": "seed",
            "maintenance-egress": "maintenance",
        }
        for name, process in expected.items():
            with self.subTest(policy=name):
                self.assertEqual(process_of(policies[name]), process)
        self.assertEqual(
            policies["worker-egress"]["egress"][0]["ports"],
            [{"protocol": "TCP", "port": 22}, {"protocol": "TCP", "port": 9418}],
        )

    def test_migrate_egress_exists_before_the_migrate_job_starts(self) -> None:
        policies = render_policies("--set", "backing.postgres.mode=shared")
        for name in ("migrate-egress", "migrate-backing-egress"):
            with self.subTest(policy=name):
                hook = hook_of(policies[name])
                self.assertEqual(hook.get("hook"), "pre-install,pre-upgrade")
                self.assertLess(int(hook["hook-weight"]), MIGRATE_JOB_HOOK_WEIGHT)
                self.assertEqual(hook["hook-delete-policy"], "before-hook-creation,hook-succeeded")
        for name in ("api-backing-egress", "worker-backing-egress", "seed-egress"):
            with self.subTest(policy=name):
                self.assertEqual(hook_of(policies[name]), {})

    def test_policies_before_the_migrate_job_allow_dns(self) -> None:
        for compatible in ("true", "false"):
            policies = render(
                "--set",
                "backing.postgres.mode=shared",
                "--set",
                f"networkPolicy.dns.k3sCompatible={compatible}",
            )
            allowed = policies["egress"]["egress"]
            dns = [rule for rule in allowed if {port["port"] for port in rule["ports"]} == {53}]
            self.assertEqual(len(dns), 2 if compatible == "true" else 1)
            for name in ("migrate-egress", "migrate-backing-egress"):
                with self.subTest(policy=name, k3s_compatible=compatible):
                    self.assertEqual(policies[name]["egress"][: len(dns)], dns)

    def test_shared_egress_allows_dns_first(self) -> None:
        egress = render("--set", "networkPolicy.dns.k3sCompatible=false")["egress"]["egress"]
        self.assertEqual(
            egress[0]["to"],
            [
                {
                    "namespaceSelector": {
                        "matchLabels": {"kubernetes.io/metadata.name": "kube-system"}
                    },
                    "podSelector": {"matchLabels": {"k8s-app": "kube-dns"}},
                }
            ],
        )
        alloy = egress[1]["to"][0]["podSelector"]["matchLabels"]
        self.assertEqual(alloy["app.kubernetes.io/name"], "alloy")

    def test_redis_admits_only_the_api(self) -> None:
        policies = render("--set", "redis.enabled=true")
        redis = policies[f"{RELEASE}-redis-ingress"]
        self.assertEqual(process_of(redis), "redis")
        [rule] = redis["ingress"]
        self.assertEqual(rule["from"][0]["podSelector"]["matchLabels"]["baukit.dev/process"], "api")

    def test_flagd_admits_only_api_and_worker_on_the_ofrep_port(self) -> None:
        policies = render()
        flagd = policies[f"{RELEASE}-flagd-ingress"]
        self.assertEqual(process_of(flagd), "flagd")
        [rule] = flagd["ingress"]
        sources = [
            peer["podSelector"]["matchLabels"]["baukit.dev/process"] for peer in rule["from"]
        ]
        self.assertEqual(sources, ["api", "worker"])
        self.assertEqual(rule["ports"], [{"port": 8016, "protocol": "TCP"}])
        for process in ("api", "worker"):
            with self.subTest(process=process):
                egress = policies[f"{RELEASE}-flagd-{process}-egress"]
                self.assertEqual(process_of(egress), process)
                [target] = egress["egress"][0]["to"]
                self.assertEqual(
                    target["podSelector"]["matchLabels"]["baukit.dev/process"], "flagd"
                )

    def test_disabled_flags_render_no_flagd_policy(self) -> None:
        policies = render("--set", "flags.enabled=false")
        self.assertFalse([name for name in policies if "flagd" in name])

    def test_disabled_network_policy_renders_nothing(self) -> None:
        self.assertEqual(render("--set", "networkPolicy.enabled=false"), {})


if __name__ == "__main__":
    unittest.main()
