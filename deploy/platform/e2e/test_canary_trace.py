import contextlib
import importlib.util
import io
import json
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse

import yaml

E2E = Path(__file__).resolve().parent
COLLECTOR = E2E.parent / "observability-stack/otel-collector.yaml"
SPEC = importlib.util.spec_from_file_location("canary_trace", E2E / "canary_trace.py")
assert SPEC is not None and SPEC.loader is not None
canary_trace = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(canary_trace)

COLLECTOR_IP = "10.43.0.42"
TRACEPARENT_FIELDS = 4


def tempo_trace(workload):
    attributes = [{"key": "service.name", "value": {"stringValue": "e2e-echo-api"}}]
    if workload is not None:
        attributes.append({"key": "baukit.workload", "value": {"stringValue": workload}})
    return {
        "trace": {
            "resourceSpans": [
                {
                    "resource": {"attributes": attributes},
                    "scopeSpans": [{"spans": [{"name": "GET /traced"}]}],
                }
            ]
        }
    }


class FakeCluster:
    """An echo pod that records each traced request's trace id, and a Tempo that serves it."""

    def __init__(self, workload):
        self.workload = workload
        self.traces = set()
        self.servers = [self.server(self.echo_handler()), self.server(self.tempo_handler())]

    def server(self, handler):
        server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        return server

    def url(self, index):
        return f"http://127.0.0.1:{self.servers[index].server_address[1]}"

    def echo_handler(self):
        cluster = self

        class Echo(BaseHTTPRequestHandler):
            def do_GET(self):
                query = parse_qs(urlparse(self.path).query)
                parts = self.headers.get("traceparent", "").split("-")
                ok = query.get("collector") == [COLLECTOR_IP] and len(parts) == TRACEPARENT_FIELDS
                if ok:
                    cluster.traces.add(parts[1])
                self.send_response(200 if ok else 400)
                self.end_headers()

            def log_message(self, *_):
                pass

        return Echo

    def tempo_handler(self):
        cluster = self

        class Tempo(BaseHTTPRequestHandler):
            def do_GET(self):
                trace_id = self.path.rsplit("/", 1)[-1]
                if trace_id not in cluster.traces:
                    self.send_response(404)
                    self.end_headers()
                    return
                body = json.dumps(tempo_trace(cluster.workload)).encode()
                self.send_response(200)
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass

        return Tempo

    def close(self):
        for server in self.servers:
            server.shutdown()
            server.server_close()


class CanaryTraceTest(unittest.TestCase):
    def run_check(self, workload_in_tempo):
        cluster = FakeCluster(workload_in_tempo)
        self.addCleanup(cluster.close)
        stderr = io.StringIO()
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(stderr):
            code = canary_trace.main(
                [
                    "--echo-url",
                    cluster.url(0),
                    "--tempo-url",
                    cluster.url(1),
                    "--collector-ip",
                    COLLECTOR_IP,
                    "--workload",
                    "echo-api",
                    "--timeout",
                    "0",
                ]
            )
        return code, stderr.getvalue()

    def test_a_trace_tagged_with_the_track_passes(self):
        self.assertEqual(self.run_check("echo-api"), (0, ""))

    def test_a_trace_without_the_workload_attribute_fails(self):
        code, stderr = self.run_check(None)
        self.assertEqual(code, 1)
        self.assertIn("no resource carries baukit.workload", stderr)

    def test_a_trace_from_the_other_track_fails(self):
        code, stderr = self.run_check("echo-api-primary")
        self.assertEqual(code, 1)
        self.assertIn("not 'echo-api'", stderr)


class CollectorWorkloadAttributeTest(unittest.TestCase):
    def setUp(self):
        config_map = next(yaml.safe_load_all(COLLECTOR.read_text()))
        self.config = yaml.safe_load(config_map["data"]["config.yaml"])

    def test_the_collector_tags_spans_with_the_workload_label_the_check_reads(self):
        labels = self.config["processors"]["k8sattributes"]["extract"]["labels"]
        self.assertIn(
            {
                "tag_name": canary_trace.WORKLOAD_ATTRIBUTE,
                "key": "baukit.dev/workload",
                "from": "pod",
            },
            labels,
        )

    def test_pod_attributes_are_added_before_tail_sampling_regroups_spans(self):
        processors = self.config["service"]["pipelines"]["traces"]["processors"]
        self.assertLess(processors.index("k8sattributes"), processors.index("tail_sampling"))


if __name__ == "__main__":
    unittest.main()
