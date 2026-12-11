import contextlib
import io
import json
import tempfile
import threading
import unittest
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import runbook_queries

BROKEN_MARKER = "sum(("

RUNBOOK = """# BaukitX

## First checks

```promql triage id=rate expect="> 1"
sum(rate(x{service="<service>", environment="<environment>"}[<window>]))
```

```logql triage id=errors
{namespace="<namespace>"} |= "error"
```

```promql
untagged{destination="<destination>"}
```

```sql triage id=rows
SELECT 1;
```
"""


class FakeFormatServer(BaseHTTPRequestHandler):
    seen: list[tuple[str, str]] = []

    def do_GET(self):
        url = urllib.parse.urlparse(self.path)
        query = urllib.parse.parse_qs(url.query)["query"][0]
        self.seen.append((url.path, query))
        if BROKEN_MARKER in query:
            self.reply(400, {"status": "error", "error": "parse error: unclosed paren"})
            return
        self.reply(200, {"status": "success", "data": query})

    def reply(self, code, payload):
        body = json.dumps(payload).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


class RunbookQueriesTests(unittest.TestCase):
    def setUp(self):
        FakeFormatServer.seen = []
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), FakeFormatServer)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.address = f"127.0.0.1:{self.server.server_port}"
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)

    def run_check(self, text):
        (self.directory / "x.md").write_text(text)
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            code = runbook_queries.main(
                ["--prometheus", self.address, "--loki", self.address, str(self.directory)]
            )
        return code, output.getvalue()

    def test_tagged_blocks_go_to_their_server_with_stand_ins(self):
        code, output = self.run_check(RUNBOOK)
        self.assertEqual(code, 0, output)
        self.assertEqual(
            FakeFormatServer.seen,
            [
                (
                    "/api/v1/format_query",
                    'sum(rate(x{service="runbook-check", environment="testing"}[15m]))',
                ),
                ("/loki/api/v1/format_query", '{namespace="runbook-check"} |= "error"'),
            ],
        )

    def test_a_broken_block_fails_with_its_location(self):
        code, output = self.run_check(RUNBOOK.replace("sum(rate(", "sum((rate("))
        self.assertEqual(code, 1)
        self.assertIn("x.md:5: promql: parse error: unclosed paren", output)

    def test_an_unknown_placeholder_fails_without_a_request(self):
        code, output = self.run_check(RUNBOOK.replace('"<namespace>"', '"<destination>"'))
        self.assertEqual(code, 1)
        self.assertIn("x.md:9: logql: unknown placeholder <destination>", output)
        self.assertEqual(len(FakeFormatServer.seen), 1)


if __name__ == "__main__":
    unittest.main()
