#!/usr/bin/env python3
"""Run every row of the NetworkPolicy matrix as a short-lived probe pod and compare the verdict.

A probe pod starts in the row's source namespace with the row's labels. Before it probes, the runner
waits until no other unfinished pod holds the probe pod's IP, kube-router has written the pod's
firewall chain with its egress jump and a jump to every NetworkPolicy that selects the pod on its
node, and a DNS lookup from the pod works, so a new pod's
unfenced first seconds cannot pass a deny row and its not yet admitted first seconds cannot fail an
allow row. kube-router keys local pods by IP, so a terminating pod still holding a recycled IP can
take over the chain. After the connection the pod must still own its chain without falling back to
the allowing default egress chain, or the row is an error.
A destination without a ready endpoint, a failed DNS lookup or a probe that never got that far is an
error, never a verdict.

With --across-nodes a probe pod starts on a node that has no endpoint of its destination, and
"host: node" is the control-plane node. A destination on every node that takes pods leaves no such
node, so its row probes from any node. The run fails unless an allow row and a deny row connected
from one node to another.
"""

from __future__ import annotations

import argparse
import json
import sys
import threading
import time
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass
from pathlib import Path

import netpol_matrix

process_runner = netpol_matrix.helm_yaml.process_runner
Row = netpol_matrix.Row
SUITE = Path(__file__).resolve().parent
IMAGE = "localhost/baukit-e2e/echo:local"
PROBE_LABEL = "baukit.dev/netpol-probe"
POD_PREFIX = "netpol-probe"
SENTINEL_NAME = "kubernetes.default.svc.cluster.local"
WORKERS = 16
CONNECT_TIMEOUT_SECONDS = 3
ALLOW_ATTEMPTS = 3
CHAIN_DROP_ATTEMPTS = 2
ATTEMPT_GAP_SECONDS = 2
START_TIMEOUT_SECONDS = 180
FENCE_TIMEOUT_SECONDS = 120
SENTINEL_TIMEOUT_SECONDS = 60
POLL_SECONDS = 1
FINISHED_PHASES = ("Succeeded", "Failed")
TORN_DUMP = "in kernel doesn't exist"
POD_DEADLINE_SECONDS = 900
JOB_TTL_SECONDS = 60
JOB_UID_LABEL = "batch.kubernetes.io/controller-uid"
RC_MARKER = "probe-rc="
DUMP_CHARS = 2000
HOSTNAME_LABEL = "kubernetes.io/hostname"
CONTROL_PLANE_LABEL = "node-role.kubernetes.io/control-plane"
MINIMUM_NODES = 2
KEEPS_PODS_OUT = ("NoSchedule", "NoExecute")

Runner = Callable[..., object]


class ProbeError(Exception):
    pass


class ChainDropped(ProbeError):
    """The verdict came from an unfenced pod, so the row starts over with a fresh probe pod."""


@dataclass(frozen=True)
class Outcome:
    row: Row
    status: str
    detail: str
    crossed_nodes: bool = False

    def line(self) -> str:
        return f"{self.status} {self.row.describe()}: {self.detail}"


class Cluster:
    def __init__(self, run: Runner = process_runner.run_process) -> None:
        self.run = run
        self.lock = threading.Lock()
        self.rules: dict[str, tuple[float, str]] = {}

    def kubectl(self, *args: str, stdin: str | None = None) -> str:
        result = self.run(
            ["kubectl", *args], input=stdin, capture_output=True, text=True, check=False
        )
        if result.returncode != 0:
            raise ProbeError(f"kubectl {' '.join(args)[:120]} failed: {result.stderr.strip()}")
        return result.stdout

    def json(self, *args: str) -> dict:
        return json.loads(self.kubectl(*args, "-o", "json"))

    def exec(self, namespace: str, pod: str, command: str) -> tuple[int, str]:
        output = self.kubectl(
            "exec", "-n", namespace, pod, "--", "sh", "-c", f"{command} 2>&1; echo {RC_MARKER}$?"
        )
        head, marker, code = output.rpartition(RC_MARKER)
        if not marker or not code.strip().isdigit():
            raise ProbeError(f"no exit status from the probe pod: {output.strip()[-200:]}")
        return int(code.strip()), head.strip()

    def node_rules(self, node: str, max_age: float = POLL_SECONDS) -> str:
        with self.lock:
            stamp, rules = self.rules.get(node, (0.0, ""))
            if time.monotonic() - stamp < max_age:
                return rules
            result = self.run(
                ["docker", "exec", node, "iptables-save", "-t", "filter"],
                capture_output=True,
                text=True,
                check=False,
            )
            if result.returncode == 0:
                rules = result.stdout
            elif TORN_DUMP in result.stderr:
                rules = ""
            else:
                raise ProbeError(f"iptables-save on node {node} failed: {result.stderr.strip()}")
            self.rules[node] = (time.monotonic(), rules)
            return rules


def pod_chains(rules: str, namespace: str, pod: str, address: str) -> dict[str, list[str]] | None:
    """The pod's KUBE-POD-FW chains, keyed by the chain that holds its reject rule, while an egress
    jump from the pod IP leads into them; None when kube-router does not fence the pod."""
    lines = rules.splitlines()
    egress = f'"{namespace}/{pod} out"'
    if not any(egress in line and f"-s {address}/32 " in line for line in lines):
        return None
    reject = f'"{namespace}/{pod} reject"'
    names = {line.split()[1] for line in lines if reject in line and line.startswith("-A ")}
    chains = {name: [line for line in lines if line.startswith(f"-A {name} ")] for name in names}
    return chains or None


def fenced(
    rules: str, namespace: str, pod: str, address: str, policies: tuple[str, ...] = ()
) -> bool:
    """Before the probe: the pod's chain jumps to every selecting policy. A chain built before the
    pod matched a policy falls back to the allowing default chain instead."""
    chains = pod_chains(rules, namespace, pod, address)
    return chains is not None and all(
        any(f'"{namespace}/{policy} policy"' in line for line in lines)
        for lines in chains.values()
        for policy in policies
    )


def still_fenced(rules: str, namespace: str, pod: str, address: str, egress_policed: bool) -> bool:
    """After the probe: the pod still owns its chain and, if an egress policy selects it, the
    chain did not fall back to the allowing default chain."""
    chains = pod_chains(rules, namespace, pod, address)
    return chains is not None and not (
        egress_policed
        and any('"default egress"' in line for lines in chains.values() for line in lines)
    )


def selects(selector: dict, labels: dict[str, str]) -> bool:
    if any(labels.get(key) != value for key, value in (selector.get("matchLabels") or {}).items()):
        return False
    for expression in selector.get("matchExpressions") or []:
        present = expression["key"] in labels
        listed = labels.get(expression["key"]) in (expression.get("values") or [])
        matches = {
            "In": present and listed,
            "NotIn": not (present and listed),
            "Exists": present,
            "DoesNotExist": not present,
        }
        if not matches[expression["operator"]]:
            return False
    return True


def selecting_policies(cluster: Cluster, namespace: str, labels: dict[str, str]) -> list[dict]:
    policies = cluster.json("get", "networkpolicies", "-n", namespace)
    return [
        item
        for item in policies.get("items") or []
        if selects(item["spec"].get("podSelector") or {}, labels)
    ]


def other_pods_with_ip(cluster: Cluster, namespace: str, pod: str, address: str) -> list[str]:
    pods = cluster.json("get", "pods", "-A", "--field-selector", f"status.podIP={address}")
    return [
        f"{item['metadata']['namespace']}/{item['metadata']['name']}"
        for item in pods.get("items") or []
        if (item["metadata"]["namespace"], item["metadata"]["name"]) != (namespace, pod)
        and (item.get("status") or {}).get("phase") not in FINISHED_PHASES
    ]


def classify(code: int, output: str) -> tuple[str, str]:
    if code == 0:
        return "allow", "connected"
    if "bad address" in output:
        raise ProbeError(f"the probe could not resolve its target: {output}")
    if "timed out" in output:
        return "deny", "timed out"
    return "deny", "refused" if not output else f"refused ({output})"


def probe_labels(row: Row) -> dict[str, str]:
    return {**row.labels, PROBE_LABEL: "true"}


def away_from(nodes: list[str]) -> dict:
    expression = {"key": HOSTNAME_LABEL, "operator": "NotIn", "values": nodes}
    terms = [{"matchExpressions": [expression]}]
    return {
        "nodeAffinity": {
            "requiredDuringSchedulingIgnoredDuringExecution": {"nodeSelectorTerms": terms}
        }
    }


def job_manifest(row: Row, name: str, avoid_nodes: list[str] | None = None) -> dict:
    labels = probe_labels(row)
    placement = {"affinity": away_from(avoid_nodes)} if avoid_nodes else {}
    return {
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {
            "name": name,
            "namespace": row.namespace,
            "labels": {
                "app.kubernetes.io/name": "netpol-probe",
                "app.kubernetes.io/part-of": "e2e",
                "baukit.dev/process": "probe",
            },
        },
        "spec": {
            "backoffLimit": 0,
            "activeDeadlineSeconds": POD_DEADLINE_SECONDS,
            "ttlSecondsAfterFinished": JOB_TTL_SECONDS,
            "template": {
                "metadata": {"labels": labels},
                "spec": {
                    **placement,
                    "restartPolicy": "Never",
                    "automountServiceAccountToken": False,
                    "enableServiceLinks": False,
                    "terminationGracePeriodSeconds": 0,
                    "securityContext": {
                        "runAsNonRoot": True,
                        "runAsUser": 101,
                        "runAsGroup": 101,
                        "seccompProfile": {"type": "RuntimeDefault"},
                    },
                    "containers": [
                        {
                            "name": "probe",
                            "image": IMAGE,
                            "imagePullPolicy": "IfNotPresent",
                            "command": ["sleep", str(POD_DEADLINE_SECONDS)],
                            "readinessProbe": {
                                "exec": {"command": ["false"]},
                                "periodSeconds": 300,
                            },
                            "resources": {
                                "requests": {
                                    "cpu": "10m",
                                    "memory": "16Mi",
                                    "ephemeral-storage": "8Mi",
                                },
                                "limits": {
                                    "cpu": "100m",
                                    "memory": "32Mi",
                                    "ephemeral-storage": "32Mi",
                                },
                            },
                            "securityContext": {
                                "allowPrivilegeEscalation": False,
                                "readOnlyRootFilesystem": True,
                                "capabilities": {"drop": ["ALL"]},
                            },
                        }
                    ],
                },
            },
        },
    }


def job_pod_name(cluster: Cluster, namespace: str, job_uid: str) -> str:
    pods = cluster.json("get", "pods", "-n", namespace, "-l", f"{JOB_UID_LABEL}={job_uid}")
    items = pods.get("items") or []
    return items[0]["metadata"]["name"] if items else ""


def ready_pods(cluster: Cluster, namespace: str, labels: dict[str, str]) -> list[dict]:
    pods = cluster.json("get", "pods", "-n", namespace, "-l", netpol_matrix.selector(labels))
    ready = [
        pod
        for pod in pods.get("items") or []
        if PROBE_LABEL not in (pod["metadata"].get("labels") or {})
        and any(
            item["type"] == "Ready" and item["status"] == "True"
            for item in (pod.get("status") or {}).get("conditions") or []
        )
    ]
    if not ready:
        raise ProbeError(f"no ready pod in {namespace} matches {netpol_matrix.selector(labels)}")
    return ready


def ready_endpoints(cluster: Cluster, name: str, namespace: str, port: int) -> list[dict]:
    service = cluster.json("get", "service", "-n", namespace, name)
    ports = [item for item in service["spec"].get("ports") or [] if item["port"] == port]
    if not ports:
        raise ProbeError(f"Service {namespace}/{name} has no port {port}")
    port_name = ports[0].get("name")
    slices = cluster.json(
        "get", "endpointslices", "-n", namespace, "-l", f"kubernetes.io/service-name={name}"
    )
    ready = [
        endpoint
        for item in slices.get("items") or []
        if any(
            (entry.get("name") or None) == (port_name or None) for entry in item.get("ports") or []
        )
        for endpoint in item.get("endpoints") or []
        if (endpoint.get("conditions") or {}).get("ready")
    ]
    if not ready:
        raise ProbeError(f"Service {namespace}/{name} has no ready endpoint for port {port}")
    return ready


@dataclass(frozen=True)
class Nodes:
    """The nodes of a cluster with more than one."""

    control_plane: str
    control_plane_ip: str
    take_pods: frozenset[str]


def internal_ip(node: dict) -> str:
    addresses = node["status"]["addresses"]
    return next(item["address"] for item in addresses if item["type"] == "InternalIP")


def load_nodes(cluster: Cluster) -> Nodes:
    items = cluster.json("get", "nodes")["items"]
    control_plane = next(
        (item for item in items if CONTROL_PLANE_LABEL in item["metadata"]["labels"]), None
    )
    if control_plane is None or len(items) < MINIMUM_NODES:
        raise ProbeError("--across-nodes needs a control-plane node and at least one other node")
    take_pods = frozenset(
        item["metadata"]["name"]
        for item in items
        if not any(taint["effect"] in KEEPS_PODS_OUT for taint in item["spec"].get("taints") or [])
    )
    return Nodes(control_plane["metadata"]["name"], internal_ip(control_plane), take_pods)


def destination_nodes(cluster: Cluster, row: Row, nodes: Nodes) -> set[str]:
    """The nodes that can answer the row's connection; empty for an address outside the nodes."""
    if row.kind == "service":
        name, namespace = row.target.split(".")
        return {item["nodeName"] for item in ready_endpoints(cluster, name, namespace, row.port)}
    if row.kind == "pod":
        pods = ready_pods(cluster, row.pod_namespace, row.pod_labels)
        return {pod["spec"]["nodeName"] for pod in pods}
    return {nodes.control_plane} if row.target == netpol_matrix.NODE_HOST else set()


def destination_address(cluster: Cluster, row: Row, node_ip: str) -> str:
    if row.kind == "service":
        name, namespace = row.target.split(".")
        ready_endpoints(cluster, name, namespace, row.port)
        return f"{name}.{namespace}.svc.cluster.local"
    if row.kind == "pod":
        return ready_pods(cluster, row.pod_namespace, row.pod_labels)[0]["status"]["podIP"]
    return node_ip if row.target == netpol_matrix.NODE_HOST else row.target


def row_avoid_nodes(cluster: Cluster, row: Row, nodes: Nodes | None) -> tuple[str, ...]:
    if nodes is None:
        return ()
    destinations = destination_nodes(cluster, row, nodes)
    return tuple(sorted(destinations)) if nodes.take_pods - destinations else ()


def wait_until(check: Callable[[], bool], timeout: float, message: str) -> None:
    deadline = time.monotonic() + timeout
    while not check():
        if time.monotonic() > deadline:
            raise ProbeError(message)
        time.sleep(POLL_SECONDS)


class Probe:
    def __init__(
        self,
        cluster: Cluster,
        row: Row,
        prefix: str = POD_PREFIX,
        nodes: Nodes | None = None,
        avoid_nodes: tuple[str, ...] | None = None,
    ) -> None:
        self.cluster = cluster
        self.row = row
        self.nodes = nodes
        self._avoid_nodes = avoid_nodes
        self.name = f"{prefix}-{row.number}"
        self.pod = ""
        self.node = ""
        self.address = ""
        self.policies: tuple[str, ...] = ()
        self.egress_policed = False

    def avoid_nodes(self) -> list[str]:
        if self._avoid_nodes is not None:
            return list(self._avoid_nodes)
        return list(row_avoid_nodes(self.cluster, self.row, self.nodes))

    def crossed_nodes(self, row: Row | None = None) -> bool:
        if self.nodes is None:
            return False
        destinations = destination_nodes(self.cluster, row or self.row, self.nodes)
        return bool(destinations) and self.node not in destinations

    def start(self) -> tuple[str, str]:
        namespace = self.row.namespace
        manifest = job_manifest(self.row, self.name, self.avoid_nodes())
        self.cluster.kubectl(
            "delete",
            "job",
            "-n",
            namespace,
            self.name,
            "--ignore-not-found",
            "--wait=true",
            "--cascade=foreground",
        )
        job_uid = self.cluster.kubectl(
            "create",
            "-f",
            "-",
            "-o",
            "jsonpath={.metadata.uid}",
            stdin=json.dumps(manifest),
        ).strip()
        wait_until(
            lambda: bool(self.find_pod(job_uid)),
            START_TIMEOUT_SECONDS,
            f"job {self.name} created no pod",
        )
        self.cluster.kubectl(
            "wait",
            "-n",
            namespace,
            f"pod/{self.pod}",
            "--for=jsonpath={.status.phase}=Running",
            f"--timeout={START_TIMEOUT_SECONDS}s",
        )
        pod = self.cluster.json("get", "pod", "-n", namespace, self.pod)
        node = pod["spec"]["nodeName"]
        address = pod["status"]["podIP"]
        selecting = selecting_policies(self.cluster, namespace, probe_labels(self.row))
        self.policies = tuple(item["metadata"]["name"] for item in selecting)
        self.egress_policed = any(
            "Egress" in (item["spec"].get("policyTypes") or []) for item in selecting
        )
        wait_until(
            lambda: not other_pods_with_ip(self.cluster, namespace, self.pod, address),
            FENCE_TIMEOUT_SECONDS,
            f"another unfinished pod still holds the probe pod's IP {address}",
        )
        wait_until(
            lambda: self.fenced(node, address),
            FENCE_TIMEOUT_SECONDS,
            f"kube-router wrote no firewall chain for the probe pod on {node}",
        )
        wait_until(
            lambda: self.cluster.exec(namespace, self.pod, f"nslookup {SENTINEL_NAME}")[0] == 0,
            SENTINEL_TIMEOUT_SECONDS,
            f"the known-allow DNS lookup of {SENTINEL_NAME} never worked from the probe pod",
        )
        self.node, self.address = node, address
        return node, self.node_ip(node)

    def find_pod(self, job_uid: str) -> str:
        self.pod = job_pod_name(self.cluster, self.row.namespace, job_uid)
        return self.pod

    def fenced(self, node: str, address: str, max_age: float = POLL_SECONDS) -> bool:
        rules = self.cluster.node_rules(node, max_age)
        return fenced(rules, self.row.namespace, self.pod, address, self.policies)

    def check_still_fenced(self) -> None:
        rules = self.cluster.node_rules(self.node, max_age=0)
        namespace = self.row.namespace
        if still_fenced(rules, namespace, self.pod, self.address, self.egress_policed):
            return
        chains = pod_chains(rules, namespace, self.pod, self.address) or {}
        dump = " | ".join(line for lines in chains.values() for line in lines)
        raise ChainDropped(
            "kube-router dropped the probe pod's firewall chain during the probe: "
            f"{dump[:DUMP_CHARS] or 'no chain'}"
        )

    def node_ip(self, node: str) -> str:
        if self.nodes is not None:
            return self.nodes.control_plane_ip
        return internal_ip(self.cluster.json("get", "node", node))

    def resolve(self, address: str, row: Row | None = None) -> None:
        target = row or self.row
        if target.kind != "service":
            return
        code, output = self.cluster.exec(target.namespace, self.pod, f"nslookup {address}")
        if code != 0:
            raise ProbeError(f"DNS lookup of {address} failed: {output[-200:]}")

    def connect(self, address: str, row: Row | None = None) -> tuple[str, str, int]:
        target = row or self.row
        attempts = ALLOW_ATTEMPTS if target.expect == "allow" else 1
        command = f"nc -v -z -w {CONNECT_TIMEOUT_SECONDS} {address} {target.port}"
        verdict, reason = "deny", ""
        for attempt in range(1, attempts + 1):
            verdict, reason = classify(*self.cluster.exec(target.namespace, self.pod, command))
            if verdict == "allow":
                return verdict, reason, attempt
            if attempt < attempts:
                time.sleep(ATTEMPT_GAP_SECONDS)
        return verdict, reason, attempts

    def check_row(self, row: Row, node_ip: str) -> Outcome:
        try:
            address = destination_address(self.cluster, row, node_ip)
            self.resolve(address, row)
            verdict, reason, attempts = self.connect(address, row)
            self.check_still_fenced()
            crossed = self.crossed_nodes(row)
        except ChainDropped:
            raise
        except ProbeError as error:
            return Outcome(row, "ERROR", str(error))
        tries = f", {attempts} attempts" if attempts > 1 else ""
        route = f", from {self.node} to another node" if crossed else ""
        if verdict == row.expect:
            return Outcome(row, "PASS", f"{verdict} ({reason}{tries}{route})", crossed)
        return Outcome(
            row,
            "FAIL",
            f"expected {row.expect}, got {verdict} ({reason}{tries}{route}) to {address}",
            crossed,
        )

    def stop(self) -> None:
        self.cluster.run(
            [
                "kubectl",
                "delete",
                "job",
                "-n",
                self.row.namespace,
                self.name,
                "--wait=false",
                "--cascade=background",
                "--ignore-not-found",
            ],
            capture_output=True,
            text=True,
            check=False,
        )


def run_group(
    cluster: Cluster,
    rows: list[Row],
    prefix: str = POD_PREFIX,
    nodes: Nodes | None = None,
    avoid_nodes: tuple[str, ...] | None = None,
) -> list[Outcome]:
    outcomes: list[Outcome] = []
    pending = list(rows)
    chain_drops: dict[int, int] = {}
    while pending:
        probe = Probe(cluster, pending[0], prefix, nodes, avoid_nodes)
        try:
            _, node_ip = probe.start()
            remaining: list[Row] = []
            for idx, row in enumerate(pending):
                try:
                    outcomes.append(probe.check_row(row, node_ip))
                except ChainDropped as error:
                    drops = chain_drops.get(row.number, 0) + 1
                    chain_drops[row.number] = drops
                    if drops >= CHAIN_DROP_ATTEMPTS:
                        outcomes.append(
                            Outcome(row, "ERROR", f"{error} ({CHAIN_DROP_ATTEMPTS} probe pods)")
                        )
                        remaining = pending[idx + 1 :]
                    else:
                        remaining = pending[idx:]
                    break
            pending = remaining
        except ProbeError as error:
            outcomes.extend(Outcome(row, "ERROR", str(error)) for row in pending)
            pending = []
        finally:
            probe.stop()
    return outcomes


def run_row(
    cluster: Cluster, row: Row, prefix: str = POD_PREFIX, nodes: Nodes | None = None
) -> Outcome:
    return run_group(cluster, [row], prefix, nodes)[0]


def group_rows(
    cluster: Cluster, rows: list[Row], nodes: Nodes | None = None
) -> tuple[list[tuple[list[Row], tuple[str, ...]]], list[Outcome]]:
    grouped: dict[tuple[str, tuple[tuple[str, str], ...], tuple[str, ...]], list[Row]] = {}
    errors: list[Outcome] = []
    for row in rows:
        try:
            avoid = row_avoid_nodes(cluster, row, nodes)
        except ProbeError as error:
            errors.append(Outcome(row, "ERROR", str(error)))
            continue
        key = (row.namespace, tuple(sorted(row.labels.items())), avoid)
        grouped.setdefault(key, []).append(row)
    ordered = sorted(
        ((bucket, key[2]) for key, bucket in grouped.items()),
        key=lambda item: (-len(item[0]), item[0][0].number),
    )
    return ordered, errors


def row_namespaces(row: Row) -> set[str]:
    namespaces = {row.namespace}
    if row.kind == "pod":
        namespaces.add(row.pod_namespace)
    if row.kind == "service":
        namespaces.add(row.target.split(".")[1])
    return namespaces


def absent_namespaces(cluster: Cluster, rows: list[Row]) -> set[str]:
    wanted = set().union(*(row_namespaces(row) for row in rows))
    present = {item["metadata"]["name"] for item in cluster.json("get", "namespaces")["items"]}
    return wanted - present


def skipped_outcomes(rows: list[Row], absent: set[str]) -> list[Outcome]:
    return [
        Outcome(row, "SKIP", f"namespace {', '.join(sorted(row_namespaces(row) & absent))} absent")
        for row in rows
        if row_namespaces(row) & absent
    ]


def uncrossed_verdicts(outcomes: list[Outcome]) -> list[str]:
    """The expectations that no passing row proved between two nodes."""
    proved = {item.row.expect for item in outcomes if item.status == "PASS" and item.crossed_nodes}
    return [expect for expect in ("allow", "deny") if expect not in proved]


def run_matrix(
    cluster: Cluster, rows: list[Row], workers: int, prefix: str, nodes: Nodes | None = None
) -> list[Outcome]:
    groups, outcomes = group_rows(cluster, rows, nodes)
    for outcome in outcomes:
        print(outcome.line(), flush=True)
    with ThreadPoolExecutor(max_workers=workers) as pool:
        futures = [
            pool.submit(run_group, cluster, bucket, prefix, nodes, avoid)
            for bucket, avoid in groups
        ]
        for future in as_completed(futures):
            for outcome in future.result():
                outcomes.append(outcome)
                print(outcome.line(), flush=True)
    return sorted(outcomes, key=lambda item: item.row.number)


def summary(outcomes: list[Outcome], seconds: float) -> str:
    counts = {
        status: sum(item.status == status for item in outcomes)
        for status in ("PASS", "FAIL", "ERROR", "SKIP")
    }
    skipped = f", {counts['SKIP']} skipped" if counts["SKIP"] else ""
    return (
        f"netpol matrix: {len(outcomes)} rows, {counts['PASS']} passed, "
        f"{counts['FAIL']} mismatched, {counts['ERROR']} errors{skipped} in {seconds:.0f}s"
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--matrix", type=Path, default=SUITE / "matrix.yaml")
    parser.add_argument("--rows", type=int, nargs="*", help="run only these row numbers")
    parser.add_argument("--workers", type=int, default=WORKERS)
    parser.add_argument(
        "--pod-prefix",
        default=POD_PREFIX,
        help="probe pod name prefix, unique per concurrent suite",
    )
    parser.add_argument(
        "--skip-absent-namespaces",
        action="store_true",
        help="report rows whose namespace does not exist as SKIP instead of probing them",
    )
    parser.add_argument(
        "--across-nodes",
        action="store_true",
        help="probe from a node without an endpoint of the destination",
    )
    args = parser.parse_args(argv)
    rows = netpol_matrix.load(args.matrix)
    if args.rows:
        rows = [row for row in rows if row.number in set(args.rows)]
    started = time.monotonic()
    cluster = Cluster()
    skipped: list[Outcome] = []
    if args.skip_absent_namespaces:
        skipped = skipped_outcomes(rows, absent_namespaces(cluster, rows))
        for item in skipped:
            print(item.line(), flush=True)
        skipped_numbers = {item.row.number for item in skipped}
        rows = [row for row in rows if row.number not in skipped_numbers]
    nodes = load_nodes(cluster) if args.across_nodes else None
    outcomes = run_matrix(cluster, rows, args.workers, args.pod_prefix, nodes) + skipped
    bad = [item for item in outcomes if item.status not in ("PASS", "SKIP")]
    if bad:
        print("Rows that did not pass:", file=sys.stderr)
        for item in bad:
            print(f"  {item.line()}", file=sys.stderr)
    print(summary(outcomes, time.monotonic() - started), flush=True)
    uncrossed = uncrossed_verdicts(outcomes) if args.across_nodes else []
    if uncrossed:
        print(f"No passing {' and no passing '.join(uncrossed)} row crossed nodes", file=sys.stderr)
    return 1 if bad or uncrossed or len(skipped) == len(outcomes) else 0


if __name__ == "__main__":
    sys.exit(main())
