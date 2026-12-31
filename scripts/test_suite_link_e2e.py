import json
import re
import shutil
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from unittest.mock import patch

import suite_link_e2e as link

LIB = "use a;\npub mod platform;\nmod probe;\n"
ACCESS = 'pub const ROUTES: &[Route] = &[\n    (Method::GET, "/items", READ),\n];\n'
SUITE_HTTP = link.REPO / "rust/crates/baukit-suite/src/adapters/http.rs"


class OverlayTest(unittest.TestCase):
    def setUp(self) -> None:
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        self.product = root / "shop"
        self.crate = self.product / "backend/crates/shop-bin"
        (self.crate / "src").mkdir(parents=True)
        self.access = self.product / "backend/crates/shop-api/src/access.rs"
        self.access.parent.mkdir(parents=True)
        self.access.write_text(ACCESS)
        (self.product / "backend/migrations").mkdir()
        (self.product / "backend/migrations/0020_platform.sql").touch()
        (self.crate / "src/lib.rs").write_text(LIB)
        (self.crate / "src/compose.rs").write_text("        routes(deps.api_state.clone()),\n")
        (self.crate / "Cargo.toml").write_text(
            'baukit-suite = { workspace = true, features = ["platform", "postgres"] }\n'
        )

    def test_overlay_mounts_the_suite_and_numbers_its_migrations(self) -> None:
        link.overlay(self.product)
        self.assertIn("mod suite;\n", (self.crate / "src/lib.rs").read_text())
        self.assertIn("crate::suite::router", (self.crate / "src/compose.rs").read_text())
        self.assertIn('"http"', (self.crate / "Cargo.toml").read_text())
        for name in ("suite.rs", "suite_peers.json", "suite_catalog.json"):
            self.assertTrue((self.crate / "src" / name).is_file(), name)
        suite = (self.crate / "src/suite.rs").read_text()
        for name in ("suite_peers.json", "suite_catalog.json"):
            self.assertIn(f'include_str!("{name}")', suite)
        migrations = sorted(file.name for file in (self.product / "backend/migrations").iterdir())
        self.assertEqual(
            migrations[:4],
            [
                "0020_platform.sql",
                "0021_suite.sql",
                "0022_suite_runtime.sql",
                "0023_suite_lock_order.sql",
            ],
        )
        self.assertEqual(
            [name for name in migrations if name.endswith("_platform.sql")], migrations[:1]
        )

    def test_overlay_gives_every_suite_operation_an_access_rule(self) -> None:
        link.overlay(self.product)
        rules = re.findall(r'\(Method::(\w+), "(/suite/[^"]+)", (\w+)\)', self.access.read_text())
        operations = re.findall(
            r'^    (get|post|patch|delete),\n    path = "([^"]+)",\n(.*?)^\)\]',
            SUITE_HTTP.read_text(),
            re.MULTILINE | re.DOTALL,
        )
        self.assertEqual(
            sorted(rules),
            sorted(
                (method.upper(), path, "SessionOnly" if "bearerAuth" in rest else "Public")
                for method, path, rest in operations
            ),
        )

    def test_overlay_stops_when_the_template_moved(self) -> None:
        (self.crate / "src/compose.rs").write_text("routes(state)")
        with self.assertRaises(SystemExit) as stopped:
            link.overlay(self.product)
        self.assertIn("the template moved", str(stopped.exception))


class SuiteAnswer(BaseHTTPRequestHandler):
    """Answers with the span's own tracestate, as baukit-http does, and a clock on /suite/clock."""

    asked: list[str | None] = []

    def do_GET(self) -> None:
        self.asked.append(self.headers["tracestate"])
        self.send_response(200)
        self.send_header("tracestate", "")
        if self.path.startswith("/suite/clock"):
            self.send_header("baukit-trace-clock", "baukit=lc:3")
        self.end_headers()

    def log_message(self, *_: object) -> None:
        """Keeps the test output quiet."""


class ClientTest(unittest.TestCase):
    def setUp(self) -> None:
        SuiteAnswer.asked = []
        server = HTTPServer(("127.0.0.1", 0), SuiteAnswer)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.url = f"http://127.0.0.1:{server.server_port}"

    def test_client_sends_the_clock_of_the_last_suite_answer(self) -> None:
        client = link.Client()
        for path in ("/suite/clock", "/me", "/suite/clock"):
            client.send(self.url + path)
        self.assertEqual(SuiteAnswer.asked, ["", "baukit=lc:3", "baukit=lc:3"])

    def test_a_suite_answer_without_a_clock_stops_the_run(self) -> None:
        with self.assertRaises(SystemExit) as stopped:
            link.Client().send(f"{self.url}/suite/plain")
        self.assertIn("baukit-trace-clock", str(stopped.exception))

    def test_authorize_follows_the_callback_on_the_published_port(self) -> None:
        inside = "http://localhost:8000"
        environment = {
            "ALPHA_URL": self.url,
            "ALPHA_NET_URL": inside,
            "BETA_URL": "http://beta",
            "ALPHA_TOKEN": "a",
            "BETA_TOKEN": "b",
        }
        callback = "/suite/links/callback?state=s&grant=g"
        answers = {
            f"{self.url}/me": ("{}", ""),
            "http://beta/me": ("{}", ""),
            f"{self.url}/suite/links": (
                json.dumps({"authorizeUrl": "http://beta/link?state=s&code_challenge=c"}),
                "",
            ),
            "http://beta/suite/authorizations": (
                json.dumps({"redirectUrl": f"{inside}{callback}"}),
                "",
            ),
            f"{self.url}{callback}": ("", f"{self.url}/suite/linked?request=r&code=k"),
        }
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory) / "state.json"
            with (
                patch.dict("os.environ", environment),
                patch.object(link.Client, "send", lambda _, url, *__: answers[url]),
            ):
                link.authorize(state)
            stored = json.loads(state.read_text())
        self.assertEqual((stored["request"], stored["code"]), ("r", "k"))


if __name__ == "__main__":
    unittest.main()
