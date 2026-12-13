from __future__ import annotations

import re
import shlex
import subprocess
import tempfile
import unittest
from pathlib import Path
from urllib.parse import urlsplit

import yaml
from process_runner import run_process
from test_chart_canary import API, CANARY, NAMESPACE, RELEASE, find, render, render_raw

FLAGGER_POLICY = Path(__file__).resolve().parents[1] / "deploy/platform/flagger/network-policy.yaml"
LOADTESTER = f"{RELEASE}-baukit-app-loadtester"
TRAFFIC = (*CANARY, "canary.traffic.enabled=true")
TENANT_NAMESPACE = {"kubernetes.io/metadata.name": NAMESPACE, "baukit.dev/tenant": "true"}
FLAGGER_NAMESPACE = {"kubernetes.io/metadata.name": "flagger-system"}
FLAGGER_POD = {"app.kubernetes.io/name": "flagger"}
DNS_NAMESPACE = {"kubernetes.io/metadata.name": "kube-system"}
DNS_POD = {"k8s-app": "kube-dns"}
UPSTREAM_CHART_POD = {"app": "loadtester", "app.kubernetes.io/name": "loadtester"}
SECONDS = {"s": 1, "m": 60, "h": 3600}

HEY_ANSWER = "  [{status}]\t{count} responses\n"
HEY_REFUSED = '  [{count}]\tGet "http://canary/": dial tcp 10.0.0.1:80: connection refused\n'
HEY_REPORT = """
Summary:
  Total:\t30.0020 secs

Response time histogram:
  0.000 [1]\t|\u25a0\u25a0
  0.200 [200]\t|\u25a0\u25a0

Status code distribution:
{answers}
{errors}
"""

Pod = tuple[dict, dict]


def seconds(duration: str) -> int:
    return sum(int(value) * SECONDS[unit] for value, unit in re.findall(r"(\d+)([smh])", duration))


def selects(selector: dict, labels: dict) -> bool:
    return all(labels.get(key) == value for key, value in selector["matchLabels"].items())


def selecting(docs: list[dict], labels: dict, direction: str) -> list[dict]:
    return [
        policy["spec"]
        for policy in find(docs, "NetworkPolicy")
        if direction in policy["spec"]["policyTypes"]
        and selects(policy["spec"]["podSelector"], labels)
    ]


def peer_selects(peer: dict, pod: Pod) -> bool:
    namespace, labels = pod
    if "namespaceSelector" in peer:
        in_namespace = selects(peer["namespaceSelector"], namespace)
    else:
        in_namespace = namespace == TENANT_NAMESPACE
    return in_namespace and selects(peer["podSelector"], labels)


def admits(specs: list[dict], direction: str, peer: Pod, port: int) -> bool:
    side = {"Ingress": "from", "Egress": "to"}[direction]
    return any(
        port in [item["port"] for item in rule["ports"]]
        and (side not in rule or any(peer_selects(item, peer) for item in rule[side]))
        for spec in specs
        for rule in spec.get(direction.lower()) or []
    )


def pod_labels(docs: list[dict], deployment: str) -> dict:
    return find(docs, "Deployment", deployment)[0]["spec"]["template"]["metadata"]["labels"]


def webhooks(docs: list[dict]) -> list[dict]:
    return find(docs, "Canary", API)[0]["spec"]["analysis"].get("webhooks", [])


def hey_report(statuses: dict[int, int], refused: int = 0) -> str:
    answers = "".join(
        HEY_ANSWER.format(status=status, count=count) for status, count in statuses.items()
    )
    errors = "Error distribution:\n" + HEY_REFUSED.format(count=refused) if refused else ""
    return HEY_REPORT.format(answers=answers, errors=errors)


def run_hook(hook: dict, report: str) -> subprocess.CompletedProcess[str]:
    """Runs a webhook's command as the loadtester does, with a hey that prints the report."""
    with tempfile.TemporaryDirectory() as bin_dir:
        Path(bin_dir, "report").write_text(report)
        hey = Path(bin_dir, "hey")
        hey.write_text(f"#!/bin/sh\ncat {bin_dir}/report\n")
        hey.chmod(0o755)
        return run_process(
            ["bash", "-c", hook["metadata"]["cmd"]],
            env={"PATH": f"{bin_dir}:/usr/bin:/bin"},
            capture_output=True,
            text=True,
            check=False,
        )


def hey_command(hook: dict) -> list[str]:
    command = shlex.split(hook["metadata"]["cmd"])
    return command[: command.index("|")] if "|" in command else command


def loadtester_args(docs: list[dict]) -> dict:
    [deployment] = find(docs, "Deployment", LOADTESTER)
    [container] = deployment["spec"]["template"]["spec"]["containers"]
    return dict(arg.lstrip("-").split("=", 1) for arg in container["args"])


class TrafficWebhookTest(unittest.TestCase):
    def test_traffic_is_opt_in(self) -> None:
        docs = render(*CANARY)
        self.assertEqual(webhooks(docs), [])
        names = [doc["metadata"]["name"] for doc in docs]
        self.assertEqual([name for name in names if "loadtester" in name], [])

    def test_traffic_starts_before_the_first_step_and_repeats_on_each_check(self) -> None:
        self.assertEqual(
            [hook["type"] for hook in webhooks(render(*TRAFFIC))], ["pre-rollout", "rollout"]
        )

    def test_the_hooks_reach_the_loadtester_pods(self) -> None:
        docs = render(*TRAFFIC)
        [service] = find(docs, "Service", LOADTESTER)
        self.assertTrue(
            selects({"matchLabels": service["spec"]["selector"]}, pod_labels(docs, LOADTESTER))
        )
        [port] = service["spec"]["ports"]
        self.assertEqual((port["port"], port["targetPort"]), (80, "http"))
        for hook in webhooks(docs):
            with self.subTest(hook=hook["name"]):
                self.assertEqual(hook["url"], f"http://{LOADTESTER}.{NAMESPACE}.svc.cluster.local/")

    def test_the_requests_go_to_the_canary_service(self) -> None:
        docs = render(*TRAFFIC, "service.port=8000", "canary.traffic.path=/health/public")
        for hook in webhooks(docs):
            with self.subTest(hook=hook["name"]):
                command = hey_command(hook)
                self.assertEqual(command[0], "hey")
                target = urlsplit(command[-1])
                self.assertEqual(target.netloc, f"{API}-canary.{NAMESPACE}.svc.cluster.local:8000")
                self.assertEqual(target.path, "/health/public")

    def test_each_check_sees_a_full_window_of_requests(self) -> None:
        docs = render(*TRAFFIC, "canary.metrics.interval=90s", "canary.traffic.requestsPerSecond=3")
        for hook in webhooks(docs):
            with self.subTest(hook=hook["name"]):
                self.assertEqual(hook["metadata"]["type"], "bash")
                command = hey_command(hook)
                options = dict(zip(command[1:-1:2], command[2:-1:2], strict=False))
                self.assertEqual((options["-z"], options["-q"]), ("90s", "3"))
                self.assertGreater(seconds(hook["timeout"]), 90)
                self.assertGreaterEqual(
                    seconds(loadtester_args(docs)["timeout"]), seconds(hook["timeout"])
                )

    def test_the_check_before_the_rollout_passes_only_on_successful_answers(self) -> None:
        [before, _] = webhooks(render(*TRAFFIC))
        for name, report, passes in [
            ("only 200", hey_report({200: 30}), True),
            ("200 and 204", hey_report({200: 29, 204: 1}), True),
            ("only 503", hey_report({503: 30}), False),
            ("one 500", hey_report({200: 29, 500: 1}), False),
            ("missing path", hey_report({404: 30}), False),
            ("one refused connection", hey_report({200: 29}, refused=1), False),
            ("only refused connections", hey_report({}, refused=30), False),
            ("no report", "", False),
        ]:
            with self.subTest(name=name):
                result = run_hook(before, report)
                self.assertEqual(result.returncode == 0, passes, result.stderr)
                self.assertEqual(result.stdout, report)

    def test_traffic_during_the_rollout_leaves_the_decision_to_the_metrics(self) -> None:
        [_, during] = webhooks(render(*TRAFFIC))
        for report in [hey_report({503: 30}), hey_report({}, refused=30)]:
            self.assertEqual(run_hook(during, report).returncode, 0)

    def test_traffic_needs_the_canary(self) -> None:
        result = render_raw("canary.traffic.enabled=true")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("canary.traffic.enabled needs canary.enabled=true", result.stderr)

    def test_schema_refuses_values_that_change_the_command(self) -> None:
        for setting in [
            "canary.traffic.path=/'; env #",
            "canary.traffic.path=/$(env)",
            "canary.traffic.path=no-slash",
            "canary.traffic.requestsPerSecond=0",
            "canary.traffic.requestsPerSecond=11",
        ]:
            with self.subTest(setting=setting):
                result = render_raw(*TRAFFIC, setting)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("/canary/traffic/", result.stderr)


class LoadtesterIsolationTest(unittest.TestCase):
    def setUp(self) -> None:
        self.docs = render(
            *TRAFFIC,
            "worker.enabled=true",
            "networkPolicy.additionalIngress[0].from[0].podSelector.matchLabels.role=client",
            "networkPolicy.additionalIngress[0].ports[0].port=8080",
            "networkPolicy.additionalEgress[0].to[0].podSelector.matchLabels.role=server",
            "networkPolicy.additionalEgress[0].ports[0].port=5432",
        )
        self.loadtester = pod_labels(self.docs, LOADTESTER)
        self.canary = pod_labels(self.docs, API)
        self.primary = {**self.canary, "baukit.dev/workload": f"{API}-primary"}

    def test_only_flagger_may_send_commands(self) -> None:
        ingress = selecting(self.docs, self.loadtester, "Ingress")
        self.assertEqual(len(ingress), 1)
        self.assertTrue(admits(ingress, "Ingress", (FLAGGER_NAMESPACE, FLAGGER_POD), 8080))
        for peer in [
            (TENANT_NAMESPACE, FLAGGER_POD),
            (TENANT_NAMESPACE, {"role": "client"}),
            (TENANT_NAMESPACE, self.canary),
            (FLAGGER_NAMESPACE, {"app.kubernetes.io/name": "other"}),
        ]:
            with self.subTest(peer=peer):
                self.assertFalse(admits(ingress, "Ingress", peer, 8080))

    def test_the_loadtester_reaches_only_dns_and_the_canary(self) -> None:
        egress = selecting(self.docs, self.loadtester, "Egress")
        self.assertEqual(len(egress), 1)
        self.assertTrue(admits(egress, "Egress", (DNS_NAMESPACE, DNS_POD), 53))
        self.assertTrue(admits(egress, "Egress", (TENANT_NAMESPACE, self.canary), 8080))
        worker = pod_labels(self.docs, f"{RELEASE}-baukit-app-worker")
        for labels, port in [
            (self.primary, 8080),
            (self.canary, 9090),
            (worker, 8080),
            ({"role": "server"}, 5432),
        ]:
            with self.subTest(labels=labels, port=port):
                self.assertFalse(admits(egress, "Egress", (TENANT_NAMESPACE, labels), port))

    def test_the_canary_admits_the_loadtester_and_the_primary_does_not(self) -> None:
        peer = (TENANT_NAMESPACE, self.loadtester)
        canary = selecting(self.docs, self.canary, "Ingress")
        self.assertTrue(admits(canary, "Ingress", peer, 8080))
        self.assertFalse(admits(canary, "Ingress", peer, 9090))
        primary = selecting(self.docs, self.primary, "Ingress")
        self.assertFalse(admits(primary, "Ingress", peer, 8080))

    def test_the_platform_lets_flagger_reach_every_loadtester(self) -> None:
        [policy] = [doc["spec"] for doc in yaml.safe_load_all(FLAGGER_POLICY.read_text()) if doc]
        for labels in [self.loadtester, UPSTREAM_CHART_POD]:
            with self.subTest(labels=labels):
                tenant = (TENANT_NAMESPACE, labels)
                self.assertTrue(admits([policy], "Egress", tenant, 8080))
                self.assertFalse(admits([policy], "Egress", tenant, 80))
                self.assertFalse(admits([policy], "Egress", (FLAGGER_NAMESPACE, labels), 8080))

    def test_the_loadtester_stays_isolated_without_the_app_policies(self) -> None:
        docs = render(*TRAFFIC, "networkPolicy.enabled=false")
        self.assertEqual(
            [policy["metadata"]["name"] for policy in find(docs, "NetworkPolicy")], [LOADTESTER]
        )

    def test_the_loadtester_runs_commands_for_its_own_namespace_only(self) -> None:
        pattern = re.compile(loadtester_args(self.docs)["namespace-regexp"])
        self.assertTrue(pattern.search(NAMESPACE))
        for other in [f"{NAMESPACE}-2", f"my-{NAMESPACE}", "other"]:
            self.assertIsNone(pattern.search(other))

    def test_the_loadtester_pod_has_no_identity_and_no_writable_root(self) -> None:
        [deployment] = find(self.docs, "Deployment", LOADTESTER)
        pod = deployment["spec"]["template"]["spec"]
        self.assertIs(pod["automountServiceAccountToken"], False)
        self.assertNotIn("serviceAccountName", pod)
        [container] = pod["containers"]
        self.assertNotIn("env", container)
        self.assertNotIn("envFrom", container)
        self.assertIs(container["securityContext"]["readOnlyRootFilesystem"], True)
        self.assertRegex(container["image"], r":\d+\.\d+\.\d+@sha256:[0-9a-f]{64}$")


if __name__ == "__main__":
    unittest.main()
