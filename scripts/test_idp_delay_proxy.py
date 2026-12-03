import http.client
import threading
import unittest
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from idp_delay_proxy import HoldPolicy, is_user_delete, make_handler

TOKEN_PATH = "/realms/app/protocol/openid-connect/token"
REFRESH = b"grant_type=refresh_token&refresh_token=r1"
CODE = b"grant_type=authorization_code&code=c1"


class Upstream(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    answered: list[str] = []

    def _answer(self) -> None:
        length = int(self.headers.get("Content-Length") or 0)
        self.rfile.read(length)
        Upstream.answered.append(f"{self.command} {self.path}")
        body = b'{"rotated":true}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_GET = do_POST = do_DELETE = _answer

    def log_message(self, format: str, *args: object) -> None:
        return


class HoldPolicyTest(unittest.TestCase):
    def test_holds_only_the_first_refresh_grants(self) -> None:
        policy = HoldPolicy(hold_seconds=6, remaining=1)
        self.assertFalse(policy.take("GET", TOKEN_PATH, b""))
        self.assertFalse(policy.take("POST", TOKEN_PATH, CODE))
        self.assertFalse(policy.take("POST", "/realms/app/protocol/openid-connect/logout", REFRESH))
        self.assertTrue(policy.take("POST", TOKEN_PATH, REFRESH))
        self.assertFalse(policy.take("POST", TOKEN_PATH, REFRESH))


class ProxyTest(unittest.TestCase):
    def setUp(self) -> None:
        Upstream.answered = []
        self.upstream = self._serve(Upstream)
        self.sleeps: list[tuple[float, list[str]]] = []
        policy = HoldPolicy(
            hold_seconds=6,
            remaining=1,
            sleep=lambda seconds: self.sleeps.append((seconds, list(Upstream.answered))),
        )
        upstream = urllib.parse.urlsplit(f"http://127.0.0.1:{self.upstream.server_port}")
        self.proxy = self._serve(make_handler(upstream, policy))

    def _serve(self, handler: type[BaseHTTPRequestHandler]) -> ThreadingHTTPServer:
        server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        return server

    def _post(self, body: bytes) -> tuple[int, bytes]:
        connection = http.client.HTTPConnection("127.0.0.1", self.proxy.server_port, timeout=5)
        connection.request(
            "POST",
            TOKEN_PATH,
            body=body,
            headers={"Content-Type": "application/x-www-form-urlencoded"},
        )
        response = connection.getresponse()
        result = (response.status, response.read())
        connection.close()
        return result

    def test_holds_the_answer_after_the_upstream_answered(self) -> None:
        self.assertEqual(self._post(REFRESH), (200, b'{"rotated":true}'))
        self.assertEqual(self.sleeps, [(6, [f"POST {TOKEN_PATH}"])])

    def test_passes_other_grants_and_later_refreshes_without_holding(self) -> None:
        self.assertEqual(self._post(CODE)[0], 200)
        self.assertEqual(self.sleeps, [])
        self._post(REFRESH)
        self._post(REFRESH)
        self.assertEqual(len(self.sleeps), 1)
        self.assertEqual(len(Upstream.answered), 3)


class BareNotFoundDeletesTest(unittest.TestCase):
    USER = "/admin/realms/app/users/7f0c"

    def setUp(self) -> None:
        Upstream.answered = []
        self.servers: list[ThreadingHTTPServer] = []
        self.upstream = self._serve(Upstream)
        upstream = urllib.parse.urlsplit(f"http://127.0.0.1:{self.upstream.server_port}")
        policy = HoldPolicy(hold_seconds=0, remaining=0)
        self.proxy = self._serve(make_handler(upstream, policy, bare_not_found_deletes=True))

    def _serve(self, handler: type[BaseHTTPRequestHandler]) -> ThreadingHTTPServer:
        server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        return server

    def _call(self, method: str, path: str) -> tuple[int, bytes]:
        connection = http.client.HTTPConnection("127.0.0.1", self.proxy.server_port, timeout=5)
        connection.request(method, path)
        response = connection.getresponse()
        result = (response.status, response.read())
        connection.close()
        return result

    def test_matches_only_user_deletions(self) -> None:
        self.assertTrue(is_user_delete("DELETE", self.USER))
        self.assertFalse(is_user_delete("GET", self.USER))
        self.assertFalse(is_user_delete("DELETE", "/admin/realms/app/clients/1"))

    def test_answers_user_deletions_itself_with_an_empty_404(self) -> None:
        self.assertEqual(self._call("DELETE", self.USER), (404, b""))
        self.assertEqual(Upstream.answered, [])

    def test_forwards_everything_else(self) -> None:
        self.assertEqual(self._call("GET", self.USER)[0], 200)
        self.assertEqual(self._call("DELETE", "/admin/realms/app/clients/1")[0], 200)
        self.assertEqual(
            Upstream.answered, [f"GET {self.USER}", "DELETE /admin/realms/app/clients/1"]
        )


if __name__ == "__main__":
    unittest.main()
