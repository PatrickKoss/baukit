from __future__ import annotations

import http.client
import json
import threading
import unittest
from http.server import ThreadingHTTPServer
from pathlib import Path

import helm_yaml

SINK = (
    Path(__file__).resolve().parents[1]
    / "overlays/local/components/observability/alert-sink/sink.py"
)
sink = helm_yaml.load_module("alert_sink", SINK)
OVERSIZED_BYTES = 8 * sink.MAX_BODY_BYTES


class AlertSinkTest(unittest.TestCase):
    def setUp(self) -> None:
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), sink.Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()

    def post(self, body: bytes) -> int:
        connection = http.client.HTTPConnection(*self.server.server_address, timeout=30)
        try:
            connection.request("POST", "/alerts", body, {"Content-Type": "application/json"})
            return connection.getresponse().status
        finally:
            connection.close()

    def test_oversized_post_reads_the_body_and_answers_413(self) -> None:
        self.assertEqual(self.post(b" " * OVERSIZED_BYTES), 413)

    def test_alert_post_is_kept(self) -> None:
        notification = {
            "receiver": "platform-pager",
            "alerts": [{"status": "firing", "labels": {}}],
        }

        self.assertEqual(self.post(json.dumps(notification).encode()), 200)
        self.assertIn(notification, list(sink.notifications))


if __name__ == "__main__":
    unittest.main()
