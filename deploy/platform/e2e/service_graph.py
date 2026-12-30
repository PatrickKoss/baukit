#!/usr/bin/env python3
"""Run the pinned collector with the shipped configuration and check the arrows it counts.

Needs Docker, or --binary with an otelcol-contrib of the pinned version. There is no Kubernetes API
here, so a transform processor stands in for k8sattributes: it reads the pod's namespace and
deployment from span attributes that only this script sends.
"""

from __future__ import annotations

import argparse
import contextlib
import http.client
import ipaddress
import json
import re
import secrets
import socket
import subprocess
import sys
import tempfile
import time
from collections.abc import Iterator
from dataclasses import dataclass, field, replace
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lint"))
sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "scripts"))

import helm_yaml
import process_runner

PLATFORM = Path(__file__).resolve().parents[1]
MANIFEST = PLATFORM / "observability-stack/otel-collector.yaml"
CONFIGS = ("config.yaml", "service-graph.yaml")
CLIENT, SERVER = 3, 2
ERROR = 2
PRODUCTION_CALLERS = 40
EXPORT_INTERVAL_SECONDS = 5
START_TIMEOUT_SECONDS = 60
REQUEST_TIMEOUT_SECONDS = 10
STOP_TIMEOUT_SECONDS = 20
ANY_ADDRESS = str(ipaddress.IPv4Address(0))
ARROW_TIMEOUT_SECONDS = 60
SERIES = re.compile(r"^(\w+)\{(.*)\} (\S+)$")
LABEL = re.compile(r'(\w+)="((?:[^"\\]|\\.)*)"')
METRIC = "traces_service_graph_request_total"
METRICS = {
    METRIC,
    "traces_service_graph_request_failed_total",
    "traces_service_graph_request_client_seconds",
    "traces_service_graph_request_server_seconds",
}
LABELS = {"client", "server", "connection_type", "failed"}
INVENTED_HOSTS = 5
SPAN_NANOSECONDS = 10_000_000
FORGED = "forged"
CLAIMS = {
    "service.name": FORGED,
    "k8s.namespace.name": FORGED,
    "k8s.deployment.name": FORGED,
    "db.name": FORGED,
    "deployment.environment.name": "production",
}

Arrow = tuple[str, str, str]


def shipped() -> tuple[str, dict[str, str]]:
    objects = helm_yaml.parse_documents(helm_yaml.split_documents(MANIFEST.read_text()))
    [config] = [obj for obj in objects if obj.get("kind") == "ConfigMap"]
    [deployment] = [obj for obj in objects if obj.get("kind") == "Deployment"]
    [container] = deployment["spec"]["template"]["spec"]["containers"]
    return container["image"], config["data"]


def free_ports(count: int) -> list[int]:
    sockets = [socket.socket() for _ in range(count)]
    try:
        for listener in sockets:
            listener.bind(("127.0.0.1", 0))
        return [listener.getsockname()[1] for listener in sockets]
    finally:
        for listener in sockets:
            listener.close()


def test_overrides(ports: dict[str, int]) -> dict:
    def listen(name: str) -> dict:
        return {"endpoint": f"{ANY_ADDRESS}:{ports[name]}"}

    metrics = {"host": ANY_ADDRESS, "port": ports["self"]}
    pod = [
        'set(resource.attributes["k8s.namespace.name"], span.attributes["test.namespace"])',
        'set(resource.attributes["k8s.deployment.name"], span.attributes["test.deployment"])',
    ]
    return {
        "extensions": {"health_check": listen("health")},
        "receivers": {"otlp": {"protocols": {"grpc": listen("grpc"), "http": listen("http")}}},
        "processors": {
            "tail_sampling": {"decision_wait": "2s"},
            "transform/test-pod": {"trace_statements": [{"context": "span", "statements": pod}]},
        },
        "connectors": {"service_graph": {"metrics_flush_interval": "1s"}},
        "exporters": {
            "debug": {"verbosity": "detailed"},
            "prometheus/service-graph": listen("graph"),
        },
        "service": {
            "telemetry": {
                "metrics": {"readers": [{"pull": {"exporter": {"prometheus": metrics}}}]}
            },
            "pipelines": {
                "traces": {
                    "processors": ["memory_limiter", "tail_sampling", "batch"],
                    "exporters": ["debug"],
                },
                "traces/service-graph": {
                    "processors": [
                        "memory_limiter",
                        "transform/service-graph-claims",
                        "transform/test-pod",
                        "transform/service-graph-names",
                    ]
                },
            },
        },
    }


@dataclass(frozen=True)
class Span:
    """One resource with one span. `workload` is where Kubernetes says the pod runs."""

    kind: int
    name: str
    workload: str | None
    trace: str = field(default_factory=lambda: secrets.token_hex(16))
    id: str = field(default_factory=lambda: secrets.token_hex(8))
    parent: str = ""
    status: int = 0
    attributes: dict[str, str] = field(default_factory=dict)

    def pod(self) -> dict[str, str]:
        if self.workload is None:
            return {}
        namespace, _, deployment = self.workload.partition("/")
        pod = {"test.namespace": namespace}
        return pod | {"test.deployment": deployment} if deployment else pod

    def resource_spans(self) -> dict:
        now = time.time_ns()
        body = {
            "traceId": self.trace,
            "spanId": self.id,
            "parentSpanId": self.parent,
            "name": self.name,
            "kind": self.kind,
            "startTimeUnixNano": str(now - SPAN_NANOSECONDS),
            "endTimeUnixNano": str(now),
            "attributes": key_values(self.pod() | self.attributes),
            "status": {"code": self.status},
        }
        return {
            "resource": {"attributes": key_values(CLAIMS)},
            "scopeSpans": [{"spans": [body]}],
        }


def key_values(values: dict[str, str]) -> list[dict]:
    return [{"key": key, "value": {"stringValue": value}} for key, value in values.items()]


def call(caller: str, callee: str, status: int = 0) -> tuple[Span, Span]:
    """The two halves of one call: the caller's client span and the callee's server span."""
    host = {"server.address": "public.example"}
    client = Span(CLIENT, "egress.request", caller, status=status, attributes=host)
    server = replace(
        client,
        kind=SERVER,
        name="GET /things",
        workload=callee,
        id=secrets.token_hex(8),
        parent=client.id,
        attributes={},
    )
    return client, server


class Collector:
    def __init__(self, directory: Path, binary: Path | None) -> None:
        self.directory = directory
        self.binary = binary
        self.image, self.configs = shipped()
        names = ("grpc", "http", "health", "self", "graph")
        self.ports = dict(zip(names, free_ports(len(names)), strict=True))
        self.name = f"service-graph-{secrets.token_hex(4)}"
        directory.chmod(0o755)
        for name in CONFIGS:
            (directory / name).write_text(self.configs[name])
        (directory / "test.yaml").write_text(json.dumps(test_overrides(self.ports)))

    def command(self, *arguments: str, configs: tuple[str, ...]) -> list[str]:
        if self.binary:
            files = [f"--config={self.directory / name}" for name in configs]
            return [str(self.binary), *arguments, *files]
        published = [f"--publish=127.0.0.1:{port}:{port}" for port in self.ports.values()]
        files = [f"--config=/config/{name}" for name in configs]
        mount = f"--volume={self.directory}:/config:ro"
        docker = ["docker", "run", "--rm", f"--name={self.name}", "--memory=512m"]
        return [*docker, mount, *published, self.image, *arguments, *files]

    def validate(self) -> None:
        for configs in (CONFIGS, CONFIGS[:1]):
            process_runner.run_process(self.command("validate", configs=configs), check=True)
            print(f"valid: {' + '.join(configs)}")

    @contextlib.contextmanager
    def running(self) -> Iterator[Path]:
        log = self.directory / "collector.log"
        command = self.command(configs=(*CONFIGS, "test.yaml"))
        try:
            with (
                log.open("w") as output,
                process_runner.running_process(
                    command, stdout=output, stderr=subprocess.STDOUT
                ) as process,
            ):
                self.wait_until_ready(process, log)
                yield log
                process.terminate()
                process.wait(timeout=STOP_TIMEOUT_SECONDS)
        finally:
            if not self.binary:
                process_runner.run_process(
                    ["docker", "rm", "--force", "--volumes", self.name], capture_output=True
                )

    def wait_until_ready(self, process: subprocess.Popen, log: Path) -> None:
        end = time.monotonic() + START_TIMEOUT_SECONDS
        while time.monotonic() < end:
            if process.poll() is not None:
                break
            with contextlib.suppress(OSError, http.client.HTTPException):
                self.request("health", "GET", "/")
                return
            time.sleep(0.5)
        raise SystemExit(f"the collector did not start:\n{log.read_text()}")

    def request(self, port: str, method: str, path: str, body: str | None = None) -> str:
        connection = http.client.HTTPConnection(
            "127.0.0.1", self.ports[port], timeout=REQUEST_TIMEOUT_SECONDS
        )
        try:
            headers = {"content-type": "application/json"} if body else {}
            connection.request(method, path, body, headers)
            response = connection.getresponse()
            text = response.read().decode()
        finally:
            connection.close()
        if response.status != http.client.OK:
            raise http.client.HTTPException(f"{method} {path} answered {response.status}: {text}")
        return text

    def send(self, *spans: Span) -> None:
        body = json.dumps({"resourceSpans": [span.resource_spans() for span in spans]})
        self.request("http", "POST", "/v1/traces", body)

    def series(self) -> dict[str, list[dict[str, str]]]:
        found: dict[str, list[dict[str, str]]] = {}
        for line in self.request("graph", "GET", "/metrics").splitlines():
            if match := SERIES.match(line):
                name = re.sub(r"_(bucket|sum|count)$", "", match[1])
                labels = {key: value for key, value in LABEL.findall(match[2]) if key != "le"}
                found.setdefault(name, []).append(labels)
        return found


def send_calls(collector: Collector) -> tuple[set[Arrow], dict[str, str], str]:
    """Sends every case. Returns the arrows to expect, the caller of each production trace, and the
    trace that sampling must keep."""
    expected: set[Arrow] = set()
    callers: dict[str, str] = {}
    for number in range(PRODUCTION_CALLERS):
        caller = f"shop-{number}/api"
        spans = call(caller, "billing/api")
        collector.send(*spans)
        callers[spans[0].trace] = caller
        expected.add((caller, "billing/api", ""))

    failed = call("shop/web-primary", "billing/api-primary", status=ERROR)
    collector.send(*failed)
    expected.add(("shop/web", "billing/api", ""))

    def single(caller: str | None, name: str, attributes: dict[str, str]) -> None:
        collector.send(Span(CLIENT, name, caller, attributes=attributes))

    single("shop/worker", "egress.request", {"server.address": "api.provider.example"})
    expected.add(("shop/worker", "api.provider.example", "virtual_node"))
    single("shop/other-library", "GET", {"server.address": "typed-by-a-user.example"})
    expected.add(("shop/other-library", "unknown", "virtual_node"))
    single("shop/odd-host", "egress.request", {"server.address": "billing/api"})
    expected.add(("shop/odd-host", "unknown", "virtual_node"))
    single("shop/database", "query", {"db.name": "ledger", "db.namespace": "ledger"})
    expected.add(("shop/database", "unknown", "virtual_node"))
    single("shop", "egress.request", {"server.address": "user-chosen"})
    expected.add(("shop/other", "user-chosen", "virtual_node"))
    single(None, "egress.request", {"server.address": "from-an-unknown-pod.example"})
    for number in range(INVENTED_HOSTS):
        host = f"invented-{number}.example"
        single("shop/inventor", "egress.request", {"server.address": host})
        expected.add(("shop/inventor", host, "virtual_node"))

    client, server = call("shop/late", "billing/api")
    collector.send(server)
    time.sleep(EXPORT_INTERVAL_SECONDS)
    collector.send(client)
    expected.add(("shop/late", "billing/api", ""))
    return expected, callers, failed[0].trace


def arrows(series: dict[str, list[dict[str, str]]]) -> set[Arrow]:
    return {
        (labels["client"], labels["server"], labels.get("connection_type", ""))
        for labels in series.get(METRIC, [])
    }


def wait_for(collector: Collector, expected: set[Arrow]) -> dict[str, list[dict[str, str]]]:
    end = time.monotonic() + ARROW_TIMEOUT_SECONDS
    series: dict[str, list[dict[str, str]]] = {}
    while time.monotonic() < end:
        series = collector.series()
        if expected <= arrows(series):
            break
        time.sleep(1)
    return series


def problems(
    series: dict[str, list[dict[str, str]]],
    expected: set[Arrow],
    callers: dict[str, str],
    kept: str,
    log: str,
) -> list[str]:
    found = []
    if missing := expected - arrows(series):
        found.append(f"no arrow for {sorted(missing)}")
    if extra := arrows(series) - expected:
        found.append(f"arrows nobody expects: {sorted(extra)}")
    if series.keys() != METRICS:
        found.append(f"metrics are {sorted(series)}, not {sorted(METRICS)}")
    for name, rows in series.items():
        for labels in rows:
            if not labels.keys() <= LABELS:
                found.append(f"{name} has the labels {sorted(labels)}")
    exported = set(re.findall(r"Trace ID\s*: ([0-9a-f]{32})", log))
    if kept not in exported:
        found.append("sampling did not export the trace with an error, so nothing shows it ran")
    dropped = callers.keys() - exported
    if not dropped:
        found.append(f"sampling kept all {len(callers)} production traces")
    print(f"sampling dropped {len(dropped)} of {len(callers)} production traces, arrows remain")
    return found


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--binary", type=Path, help="run this otelcol-contrib instead of the image")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="service-graph-") as directory:
        collector = Collector(Path(directory), args.binary)
        collector.validate()
        with collector.running() as log:
            expected, callers, kept = send_calls(collector)
            series = wait_for(collector, expected)
            failures = problems(series, expected, callers, kept, log.read_text())
        for failure in failures:
            print(f"ERROR: {failure}", file=sys.stderr)
        if failures:
            return 1
    print(f"service graph: {len(expected)} arrows as expected")
    return 0


if __name__ == "__main__":
    sys.exit(main())
