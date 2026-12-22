import http.server
import subprocess
import sys
import threading
import unittest
from pathlib import Path

from process_runner import run_process

RELAY = Path(__file__).resolve().parent / "loopback_relay.py"
FETCH = "import sys, urllib.request as u; print(len(u.urlopen(sys.argv[1], timeout=5).read()))"
BODY = b"x" * 300_000


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        self.send_response(200)
        self.send_header("Content-Length", str(len(BODY)))
        self.end_headers()
        self.wfile.write(BODY)

    def log_message(self, format: str, *args: object) -> None:
        pass


class LoopbackRelayTest(unittest.TestCase):
    def serve(self) -> int:
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        return server.server_port

    def relay(self, ports: list[int], *command: str) -> subprocess.CompletedProcess[str]:
        flags = [flag for port in ports for flag in ("--port", str(port))]
        return run_process(
            [sys.executable, str(RELAY), *flags, "--", *command],
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )

    def fetch(self, ports: list[int], port: int) -> subprocess.CompletedProcess[str]:
        return self.relay(ports, sys.executable, "-c", FETCH, f"http://127.0.0.1:{port}/")

    def test_the_command_reaches_every_named_port_and_no_other(self) -> None:
        first, second, unnamed = self.serve(), self.serve(), self.serve()
        for port in (first, second):
            result = self.fetch([first, second], port)
            self.assertEqual(result.stdout.strip(), str(len(BODY)), result.stderr)
        refused = self.fetch([first, second], unnamed)
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("refused", refused.stderr)

    def test_the_command_does_not_see_the_interfaces_of_the_host(self) -> None:
        interfaces = "import socket; print(*(n for _, n in socket.if_nameindex()))"
        result = self.relay([self.serve()], sys.executable, "-c", interfaces)
        names = {"lo", "online0", "online1"}
        self.assertLessEqual(names, set(result.stdout.split()), result.stderr)
        self.assertNotIn("eth0", result.stdout)
        self.assertNotIn("docker", result.stdout)

    def test_the_exit_status_is_the_status_of_the_command(self) -> None:
        self.assertEqual(self.relay([self.serve()], "sh", "-c", "exit 7").returncode, 7)


if __name__ == "__main__":
    unittest.main()
