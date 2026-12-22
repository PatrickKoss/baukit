import http.server
import os
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from collections.abc import Callable
from pathlib import Path

from process_runner import run_process, start_process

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


# Ends on SIGTERM and leaves a child that ignores it.
STUBBORN = """
trap '' TERM
sleep 6000{marker} &
trap 'echo stopped >"$1.stopped"; exit' TERM
echo ready >"$1"
wait
"""


class StoppedRelayTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.temporary = Path(directory.name)
        self.ready = self.temporary / "ready"
        self.marker = f"{os.getpid()}{time.monotonic_ns() % 1000}"

    def wait_until(self, condition: Callable[[], bool]) -> None:
        deadline = time.monotonic() + 20
        while not condition():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.05)

    def running(self) -> bool:
        found = run_process(["pgrep", "-f", f"^sleep 6000{self.marker}"], capture_output=True)
        return found.returncode == 0

    def stopped_by(self, number: int) -> int:
        script = STUBBORN.format(marker=self.marker)
        command = [sys.executable, str(RELAY), "--port", "9", "--"]
        command += ["bash", "-c", script, "stubborn", str(self.ready)]
        env = {**os.environ, "TMPDIR": str(self.temporary)}
        with start_process(command, env=env) as process:
            self.wait_until(self.ready.exists)
            self.assertTrue(self.running())
            self.assertEqual(len(self.socket_directories()), 1)
            process.send_signal(number)
            return process.wait(timeout=30)

    def socket_directories(self) -> list[Path]:
        return list(self.temporary.glob("loopback-relay-*"))

    def test_a_signal_ends_the_command_and_removes_the_sockets(self) -> None:
        for number in (signal.SIGTERM, signal.SIGINT):
            with self.subTest(signal=number):
                self.ready.unlink(missing_ok=True)
                self.assertEqual(self.stopped_by(number), 128 + number)
                self.assertFalse(self.running())
                self.assertEqual(self.socket_directories(), [])
                self.assertTrue(self.ready.with_name("ready.stopped").exists())

    def test_a_killed_relay_leaves_nothing_behind(self) -> None:
        self.stopped_by(signal.SIGKILL)
        self.wait_until(lambda: not self.running())
        self.wait_until(lambda: self.socket_directories() == [])


if __name__ == "__main__":
    unittest.main()
