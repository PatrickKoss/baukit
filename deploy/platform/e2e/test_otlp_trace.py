import contextlib
import importlib.util
import io
import json
import sys
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse

SPEC = importlib.util.spec_from_file_location(
    "otlp_trace", Path(__file__).resolve().parent / "otlp_trace.py"
)
assert SPEC is not None and SPEC.loader is not None
otlp_trace = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(otlp_trace)

TRACE_ID = "4bf92f3577b34da6a3ce929d0e0e4736"


def tempo_trace(status=409, events=None):
    if events is None:
        events = [
            {
                "name": "baukit.protocol",
                "attributes": [
                    {"key": "protocol.model", "value": {"stringValue": "SyncPull"}},
                    {"key": "protocol.event", "value": {"stringValue": "Begin"}},
                    {"key": "protocol.resync", "value": {"boolValue": True}},
                ],
            }
        ]
    span = {
        "name": "http.request",
        "attributes": [{"key": "http.response.status_code", "value": {"intValue": str(status)}}],
        "events": events,
    }
    return {"trace": {"resourceSpans": [{"scopeSpans": [{"spans": [span]}]}]}}


class Fake(BaseHTTPRequestHandler):
    api_status = 409
    traceparent = f"00-{TRACE_ID}-00f067aa0ba902b7-01"
    tempo_answers: list = []
    queries: list = []

    def log_message(self, *args):
        pass

    def reply(self, status, body=b"", headers=None):
        self.send_response(status)
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        url = urlparse(self.path)
        if url.path == "/sync/items":
            Fake.queries.append(parse_qs(url.query))
            self.reply(Fake.api_status, b"{}", {"traceparent": Fake.traceparent})
        elif url.path == f"/api/v2/traces/{TRACE_ID}":
            answer = (
                Fake.tempo_answers.pop(0) if len(Fake.tempo_answers) > 1 else Fake.tempo_answers[0]
            )
            if answer is None:
                self.reply(404)
            else:
                self.reply(200, json.dumps(answer).encode())
        else:
            self.reply(404)


class OtlpTraceTests(unittest.TestCase):
    def setUp(self):
        Fake.api_status = 409
        Fake.traceparent = f"00-{TRACE_ID}-00f067aa0ba902b7-01"
        Fake.tempo_answers = [tempo_trace()]
        Fake.queries = []
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Fake)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        otlp_trace.POLL_SECONDS = 0

    def run_check(self, timeout="5"):
        err, out = io.StringIO(), io.StringIO()
        args = ["--api-url", self.url, "--tempo-url", self.url, "--timeout", timeout]
        with contextlib.redirect_stderr(err), contextlib.redirect_stdout(out):
            code = otlp_trace.main(args)
        return code, out.getvalue() + err.getvalue()

    def test_passes_once_tempo_returns_the_trace_with_its_protocol_event(self):
        Fake.tempo_answers = [None, None, tempo_trace()]
        code, output = self.run_check()
        self.assertEqual(code, 0, output)
        self.assertIn(TRACE_ID, output)
        (query,) = Fake.queries
        self.assertEqual(query["afterRevision"], [str(2**62)])

    def test_fails_when_the_trace_lacks_the_protocol_event(self):
        Fake.tempo_answers = [tempo_trace(events=[])]
        code, output = self.run_check(timeout="0")
        self.assertEqual(code, 1)
        self.assertIn("baukit.protocol event SyncPull/Begin", output)

    def test_fails_when_the_trace_holds_another_request(self):
        Fake.tempo_answers = [tempo_trace(status=200)]
        code, output = self.run_check(timeout="0")
        self.assertEqual(code, 1)
        self.assertIn("http.response.status_code 409", output)

    def test_fails_when_tempo_never_has_the_trace(self):
        Fake.tempo_answers = [None]
        code, output = self.run_check(timeout="0")
        self.assertEqual(code, 1)
        self.assertIn("Tempo answered 404", output)

    def test_fails_when_the_api_does_not_reject_the_cursor(self):
        Fake.api_status = 200
        code, output = self.run_check()
        self.assertEqual(code, 1)
        self.assertIn("answered 200, want 409", output)

    def test_fails_when_the_api_did_not_sample_the_request(self):
        Fake.traceparent = f"00-{TRACE_ID}-00f067aa0ba902b7-00"
        code, output = self.run_check()
        self.assertEqual(code, 1)
        self.assertIn("did not sample", output)


if __name__ == "__main__":
    sys.exit(unittest.main())
