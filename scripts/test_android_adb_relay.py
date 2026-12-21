import json
import os
import signal
import socket
import struct
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

from process_runner import run_process, start_process

LAUNCHER = (
    Path(__file__).resolve().parents[1] / "templates/mobile/mobile/scripts/qa/android-emulator.sh"
)
HEADER = struct.Struct("<4s5I")
OFFER = 1024 * 1024
TIMEOUT = 10
FAKE_EMULATOR = r"""
import json, os, socket, sys
from pathlib import Path

state = Path(os.environ["STATE"])
adbd = socket.socket()
adbd.bind(("127.0.0.1", int(sys.argv[sys.argv.index("-ports") + 1].split(",")[1])))
(state / "launch.json").write_text(json.dumps({"pid": os.getpid(), "args": sys.argv[1:]}))
if "crash" in sys.argv:
    sys.exit(139)
adbd.listen()
report = socket.create_connection(("127.0.0.1", int(os.environ["ANDROID_ADB_SERVER_PORT"])))
report.sendall(b"ignored")
report.close()
while True:
    client, _ = adbd.accept()
    while data := client.recv(65536):
        client.sendall(data)
    client.close()
"""


def free_console_port() -> int:
    while True:
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            adb_port = probe.getsockname()[1]
        with socket.socket() as probe:
            if adb_port % 2 and probe.connect_ex(("127.0.0.1", adb_port - 1)):
                return adb_port - 1


def receive(source: socket.socket, size: int) -> bytes:
    data = b""
    while len(data) < size and (part := source.recv(size - len(data))):
        data += part
    return data


class AndroidAdbRelayTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.state = Path(directory.name)
        self.emulator = self.state / "emulator.py"
        self.emulator.write_text(FAKE_EMULATOR)
        self.console = free_console_port()
        self.adb_server = socket.create_server(("127.0.0.1", 0))
        self.adb_server.settimeout(TIMEOUT)
        self.addCleanup(self.adb_server.close)
        self.environment = {
            **os.environ,
            "STATE": str(self.state),
            "ANDROID_ADB_SERVER_PORT": str(self.adb_server.getsockname()[1]),
        }

    def command(self, *extra: str) -> list[str]:
        emulator = [sys.executable, str(self.emulator), "-avd", "test", "-port", str(self.console)]
        return ["bash", str(LAUNCHER), *emulator, *extra]

    def start(self):
        process = start_process(self.command("-no-window"), env=self.environment)
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        server, _ = self.adb_server.accept()
        with server:
            server.settimeout(TIMEOUT)
            self.announcement = server.recv(1024)
        return process

    def connect(self) -> socket.socket:
        client = socket.create_connection(("127.0.0.1", self.console + 1), TIMEOUT)
        self.addCleanup(client.close)
        return client

    def test_the_emulator_keeps_its_process_and_the_adb_server_learns_the_public_port(self):
        process = self.start()
        launch = json.loads((self.state / "launch.json").read_text())
        self.assertEqual(launch["pid"], process.pid)
        ports = launch["args"][launch["args"].index("-ports") + 1].split(",")
        self.assertEqual(ports[0], str(self.console))
        self.assertNotEqual(ports[1], str(self.console + 1))
        self.assertEqual(launch["args"][-1], "-no-window")
        service = f"host:emulator:{self.console + 1}"
        self.assertEqual(self.announcement.decode(), f"{len(service):04x}{service}")

    def test_only_the_offered_payload_size_changes(self):
        self.start()
        client = self.connect()
        banner = b"host::features=shell_v2"
        client.sendall(HEADER.pack(b"CNXN", 0x01000001, OFFER, len(banner), 7, 9) + banner)
        expected = HEADER.pack(b"CNXN", 0x01000001, 16 * 1024, len(banner), 7, 9) + banner
        self.assertEqual(receive(client, len(expected)), expected)
        later = HEADER.pack(b"CNXN", 0x01000001, OFFER, 0, 7, 9) + os.urandom(3 * OFFER)
        writer = threading.Thread(target=client.sendall, args=(later,))
        writer.start()
        self.assertEqual(receive(client, len(later)), later)
        writer.join()

    def test_a_smaller_offer_and_other_first_packets_stay_as_they_are(self):
        self.start()
        for packet in (
            HEADER.pack(b"CNXN", 0x01000000, 4096, 0, 0, 9),
            HEADER.pack(b"STLS", OFFER, OFFER, 0, 0, 9),
        ):
            client = self.connect()
            client.sendall(packet)
            self.assertEqual(receive(client, len(packet)), packet)
            client.close()

    def test_the_relay_ends_with_a_killed_emulator_and_frees_the_port(self):
        process = self.start()
        client = self.connect()
        process.send_signal(signal.SIGKILL)
        process.wait()
        self.assertEqual(client.recv(1), b"")
        deadline = time.monotonic() + TIMEOUT
        while True:
            with socket.socket() as probe:
                if probe.connect_ex(("127.0.0.1", self.console + 1)):
                    break
            self.assertLess(time.monotonic(), deadline)

    def test_the_exit_status_of_the_emulator_is_kept(self):
        result = run_process(
            self.command("crash"), env=self.environment, capture_output=True, timeout=TIMEOUT
        )
        self.assertEqual(result.returncode, 139, result.stderr)

    def test_an_occupied_adb_port_is_named_and_the_emulator_does_not_start(self):
        with socket.create_server(("127.0.0.1", self.console + 1)):
            result = run_process(
                self.command(), env=self.environment, capture_output=True, text=True
            )
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"of emulator-{self.console} must be free", result.stderr)
        self.assertIn(str(self.console + 1), result.stderr)
        self.assertFalse((self.state / "launch.json").exists())


if __name__ == "__main__":
    unittest.main()
