#!/usr/bin/env python3
"""Fail when the allow-prometheus NetworkPolicy blocks a port that a baukit monitor scrapes.

Each PodMonitor and ServiceMonitor in a rendered base (base-*.yaml from validate.sh) resolves its
named port to the container port Prometheus connects to: through the pod templates of every base
in its namespace, the Services it selects, or the pods that the CNPG operator creates for a
Cluster or Pooler. Each port must be on an egress rule of allow-prometheus whose peer selects the
monitor's namespace. The baukit-app chart lets a product pick its ops port within the bounds of
values.schema.json, so the policy must admit that whole range into tenant namespaces.
"""

from __future__ import annotations

import argparse
import json
import sys
from dataclasses import dataclass
from pathlib import Path

import helm_yaml

LINT = Path(__file__).resolve().parent
CHART_SCHEMA = LINT.parents[1] / "chart/baukit-app/values.schema.json"
POLICY_NAME = "allow-prometheus"
POLICY_NAMESPACE = "observability"
NAME_LABEL = "kubernetes.io/metadata.name"
TENANT_LABELS = {NAME_LABEL: "tenant-product", "baukit.dev/tenant": "true"}
WORKLOAD_KINDS = {"Deployment", "StatefulSet", "DaemonSet"}
MONITOR_KINDS = {"PodMonitor", "ServiceMonitor"}
CNPG_GROUP = "postgresql.cnpg.io/"
CNPG_INSTANCE_METRICS = 9187
CNPG_POOLER_METRICS = 9127
MAX_PORT = 65535


@dataclass(frozen=True)
class Pod:
    namespace: str
    labels: dict
    ports: dict[str, int]


@dataclass(frozen=True)
class Scrape:
    source: str
    namespace: str
    port: int


class ResolveError(Exception):
    pass


def selects(selector: dict, labels: dict) -> bool:
    return all(labels.get(key) == value for key, value in (selector or {}).items())


def namespace_of(obj: dict, default: str = "default") -> str:
    return (obj.get("metadata") or {}).get("namespace") or default


def template_pod(obj: dict) -> Pod | None:
    if obj.get("kind") not in WORKLOAD_KINDS:
        return None
    template = (obj.get("spec") or {}).get("template") or {}
    ports = {
        port["name"]: port["containerPort"]
        for container in (template.get("spec") or {}).get("containers") or []
        for port in container.get("ports") or []
        if "name" in port
    }
    labels = (template.get("metadata") or {}).get("labels") or {}
    return Pod(namespace_of(obj), labels, ports)


def operator_pods(obj: dict) -> list[Pod]:
    if not obj.get("apiVersion", "").startswith(CNPG_GROUP):
        return []
    name, namespace = obj["metadata"]["name"], namespace_of(obj)
    if obj.get("kind") == "Cluster":
        labels = {"cnpg.io/cluster": name, "cnpg.io/podRole": "instance"}
        return [Pod(namespace, labels, {"metrics": CNPG_INSTANCE_METRICS})]
    if obj.get("kind") == "Pooler":
        return [Pod(namespace, {"cnpg.io/poolerName": name}, {"metrics": CNPG_POOLER_METRICS})]
    return []


def collect_pods(objects: list[dict]) -> list[Pod]:
    pods = []
    for obj in objects:
        pod = template_pod(obj)
        if pod is not None:
            pods.append(pod)
        pods += operator_pods(obj)
    return pods


def pod_port(pods: list[Pod], namespace: str, selector: dict, name: str) -> int | None:
    for pod in pods:
        if pod.namespace == namespace and selects(selector, pod.labels) and name in pod.ports:
            return pod.ports[name]
    return None


def monitor_namespaces(monitor: dict) -> list[str]:
    names = ((monitor.get("spec") or {}).get("namespaceSelector") or {}).get("matchNames")
    return names or [namespace_of(monitor)]


def pod_monitor_ports(monitor: dict, namespace: str, pods: list[Pod]) -> list[int]:
    selector = monitor["spec"]["selector"].get("matchLabels") or {}
    found = []
    for endpoint in monitor["spec"].get("podMetricsEndpoints") or []:
        port = endpoint.get("port") or endpoint.get("portNumber")
        if isinstance(port, int):
            found.append(port)
            continue
        resolved = pod_port(pods, namespace, selector, port)
        if resolved is None:
            raise ResolveError(f"no pod in {namespace} selected by {selector} names port {port}")
        found.append(resolved)
    return found


def service_target(service: dict, name: str, pods: list[Pod]) -> int | None:
    for item in service["spec"].get("ports") or []:
        if item.get("name") != name:
            continue
        target = item.get("targetPort", item["port"])
        if isinstance(target, int):
            return target
        return pod_port(pods, namespace_of(service), service["spec"].get("selector") or {}, target)
    return None


def service_monitor_ports(
    monitor: dict, namespace: str, services: list[dict], pods: list[Pod]
) -> list[int]:
    selector = monitor["spec"]["selector"].get("matchLabels") or {}
    chosen = [
        service
        for service in services
        if namespace_of(service) == namespace
        and selects(selector, (service.get("metadata") or {}).get("labels") or {})
    ]
    found = []
    for endpoint in monitor["spec"].get("endpoints") or []:
        port = endpoint.get("targetPort") or endpoint.get("port")
        if isinstance(port, int):
            found.append(port)
            continue
        targets = {service_target(service, port, pods) for service in chosen} - {None}
        if not targets:
            raise ResolveError(
                f"no Service in {namespace} selected by {selector} resolves port {port}"
            )
        found += sorted(target for target in targets if target is not None)
    return found


def monitor_scrapes(
    objects: list[dict], source: str, everything: list[dict]
) -> tuple[list[Scrape], list[str]]:
    pods = collect_pods(everything)
    services = [obj for obj in everything if obj.get("kind") == "Service"]
    scrapes, errors = [], []
    for monitor in objects:
        kind = monitor.get("kind")
        if kind not in MONITOR_KINDS:
            continue
        label = f"{source}: {kind} {namespace_of(monitor)}/{monitor['metadata']['name']}"
        for namespace in monitor_namespaces(monitor):
            try:
                if kind == "PodMonitor":
                    ports = pod_monitor_ports(monitor, namespace, pods)
                else:
                    ports = service_monitor_ports(monitor, namespace, services, pods)
            except ResolveError as error:
                errors.append(f"{label}: {error}")
                continue
            scrapes += [Scrape(label, namespace, port) for port in ports]
    return scrapes, errors


def find_policy(objects: list[dict]) -> dict | None:
    for obj in objects:
        metadata = obj.get("metadata") or {}
        if (
            obj.get("kind") == "NetworkPolicy"
            and metadata.get("name") == POLICY_NAME
            and metadata.get("namespace") == POLICY_NAMESPACE
        ):
            return obj
    return None


def peer_admits(peer: dict, namespace_labels: dict) -> bool:
    if "ipBlock" in peer or ("podSelector" in peer and "namespaceSelector" not in peer):
        return False
    selector = peer.get("namespaceSelector") or {}
    if selector.get("matchExpressions"):
        return False
    return selects(selector.get("matchLabels") or {}, namespace_labels)


def rule_ranges(rule: dict) -> list[tuple[int, int]]:
    ports = rule.get("ports")
    if not ports:
        return [(1, MAX_PORT)]
    return [
        (item["port"], item.get("endPort", item["port"]))
        for item in ports
        if isinstance(item.get("port"), int) and item.get("protocol", "TCP") == "TCP"
    ]


def admitted_ranges(policy: dict, namespace_labels: dict) -> list[tuple[int, int]]:
    ranges = []
    for rule in (policy.get("spec") or {}).get("egress") or []:
        peers = rule.get("to")
        if peers and not any(peer_admits(peer, namespace_labels) for peer in peers):
            continue
        ranges += rule_ranges(rule)
    return ranges


def covers(ranges: list[tuple[int, int]], low: int, high: int) -> bool:
    return any(start <= low and high <= end for start, end in ranges)


def chart_ops_range(schema: dict) -> tuple[int, int]:
    properties = schema["properties"]
    bounds = [
        properties["api"]["properties"]["ports"]["properties"]["ops"],
        properties["worker"]["properties"]["ops"]["properties"]["port"],
    ]
    return min(item["minimum"] for item in bounds), max(item["maximum"] for item in bounds)


def check(rendered: dict[str, list[dict]], schema: dict) -> list[str]:
    everything = [obj for objects in rendered.values() for obj in objects]
    policy = find_policy(everything)
    if policy is None:
        return [f"no NetworkPolicy {POLICY_NAMESPACE}/{POLICY_NAME} in the rendered bases"]
    errors = []
    for source, objects in sorted(rendered.items()):
        scrapes, unresolved = monitor_scrapes(objects, source, everything)
        errors += unresolved
        for scrape in scrapes:
            ranges = admitted_ranges(policy, {NAME_LABEL: scrape.namespace})
            if not covers(ranges, scrape.port, scrape.port):
                errors.append(
                    f"{scrape.source} scrapes {scrape.namespace} on port {scrape.port}, "
                    f"which {POLICY_NAME} egress does not allow"
                )
    low, high = chart_ops_range(schema)
    if not covers(admitted_ranges(policy, TENANT_LABELS), low, high):
        errors.append(
            f"baukit-app ops ports {low}-{high} (values.schema.json) are not all allowed by "
            f"{POLICY_NAME} egress into tenant namespaces"
        )
    return errors


def load_rendered(directory: Path) -> dict[str, list[dict]]:
    return {
        path.name: helm_yaml.parse_documents(helm_yaml.split_documents(path.read_text()))
        for path in sorted(directory.glob("base-*.yaml"))
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rendered", type=Path, required=True)
    parser.add_argument("--chart-schema", type=Path, default=CHART_SCHEMA)
    args = parser.parse_args(argv)
    errors = check(load_rendered(args.rendered), json.loads(args.chart_schema.read_text()))
    for error in errors:
        print(error, file=sys.stderr)
    if errors:
        return 1
    print("allow-prometheus admits every port the baukit monitors scrape")
    return 0


if __name__ == "__main__":
    sys.exit(main())
