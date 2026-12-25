import json
import os
import random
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
CONSOLE_PORTS = range(10000, 12700, 2)
FAKE_EMULATOR = r"""
import json, os, socket, sys, time
from pathlib import Path

state = Path(os.environ["STATE"])
port = int(sys.argv[sys.argv.index("-ports") + 1].split(",")[1])
adbd = socket.socket()
adbd.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
adbd.bind(("127.0.0.1", port))
(state / "launch.json").write_text(json.dumps({"pid": os.getpid(), "args": sys.argv[1:]}))
if "crash" in sys.argv:
    sys.exit(139)
while "boots-later" in sys.argv and not (state / "booted").exists():
    time.sleep(0.05)
adbd.listen()
report = socket.create_connection(("127.0.0.1", int(os.environ["ANDROID_ADB_SERVER_PORT"])))
service = f"host:emulator:{port}"
report.sendall(f"{len(service):04x}{service}".encode())
report.close()
adbd.settimeout(0.1)
while Path("/proc", os.environ["TEST_RUNNER_PID"]).exists():
    try:
        client, _ = adbd.accept()
    except TimeoutError:
        continue
    client.settimeout(None)
    while data := client.recv(65536):
        client.sendall(data)
    client.close()
"""


def unused(port: int) -> bool:
    with socket.socket() as probe:
        return probe.connect_ex(("127.0.0.1", port)) != 0


def free_console_port() -> int:
    """A console port whose relay ports all lie below the ports the kernel hands out."""
    for console in random.sample(CONSOLE_PORTS, len(CONSOLE_PORTS)):
        if all(map(unused, (console, console + 1, console + 10001, console + 20001))):
            return console
    raise AssertionError("no free console port")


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
            "TEST_RUNNER_PID": str(os.getpid()),
            "ANDROID_ADB_SERVER_PORT": str(self.adb_server.getsockname()[1]),
        }

    def command(self, *extra: str) -> list[str]:
        emulator = [sys.executable, str(self.emulator), "-avd", "test", "-port", str(self.console)]
        return ["bash", str(LAUNCHER), *emulator, *extra]

    def launch(self, *extra: str):
        with (self.state / "emulator.log").open("w") as log:
            process = start_process(self.command(*extra), env=self.environment, stderr=log)
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        return process

    def launch_before_boot(self):
        process = self.launch("boots-later")
        deadline = time.monotonic() + TIMEOUT
        while not (self.state / "launch.json").exists():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.05)
        return process

    def adb_script(self, *arguments: str):
        return run_process(
            [sys.executable, str(LAUNCHER.with_name("android-adb.py")), *arguments],
            env=self.environment,
            capture_output=True,
            text=True,
        )

    def start(self):
        process = self.launch("-no-window")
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
        packet = HEADER.pack(b"CNXN", 0x01000000, 4096, 0, 0, 9)
        client.sendall(packet)
        self.assertEqual(receive(client, len(packet)), packet)
        process.send_signal(signal.SIGKILL)
        process.wait()
        self.assertEqual(client.recv(1), b"")
        deadline = time.monotonic() + TIMEOUT
        while (free := self.adb_script("--require-free-ports", str(self.console), "X")).returncode:
            self.assertLess(time.monotonic(), deadline, free.stderr)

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

    def test_adb_commands_of_the_emulator_reach_the_real_server_with_the_public_serial(self):
        self.start()
        ports = json.loads((self.state / "launch.json").read_text())["args"]
        private = int(ports[ports.index("-ports") + 1].split(",")[1])
        client = socket.create_connection(("127.0.0.1", self.console + 1 + 10000), TIMEOUT)
        self.addCleanup(client.close)
        request = f"host:tport:serial:emulator-{private - 1}"
        client.sendall(f"{len(request):04x}{request}".encode())
        server, _ = self.adb_server.accept()
        self.addCleanup(server.close)
        server.settimeout(TIMEOUT)
        public = f"host:tport:serial:emulator-{self.console}"
        expected = f"{len(public):04x}{public}".encode()
        self.assertEqual(receive(server, len(expected)), expected)
        server.sendall(b"OKAY")
        self.assertEqual(receive(client, 4), b"OKAY")
        client.sendall(b"0009shell:pwd")
        self.assertEqual(receive(server, 13), b"0009shell:pwd")
        server.sendall(b"/\n")
        server.close()
        self.assertEqual(receive(client, 3), b"/\n")

    def test_a_second_relay_fails_before_the_first_emulator_booted(self):
        first = self.launch_before_boot()
        second = run_process(
            self.command(), env=self.environment, capture_output=True, text=True, timeout=TIMEOUT
        )
        self.assertEqual(second.returncode, 1)
        self.assertIn(f"of emulator-{self.console} must be free", second.stderr)
        self.assertIsNone(first.poll())

    def test_the_port_check_sees_a_relay_before_its_emulator_booted(self):
        self.launch_before_boot()
        check = self.adb_script("--require-free-ports", str(self.console), "SETTING")
        self.assertEqual(check.returncode, 1)
        self.assertIn(f"port of emulator-{self.console}", check.stderr)

    def test_a_relay_that_cannot_serve_ends_the_emulator_and_says_why(self):
        process = self.launch_before_boot()
        with socket.socket() as thief:
            thief.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            thief.bind(("127.0.0.1", self.console + 1))
            thief.listen()
            (self.state / "booted").touch()
            self.assertEqual(process.wait(TIMEOUT), -signal.SIGTERM)
        log = (self.state / "emulator.log").read_text()
        self.assertIn("the adb relay failed, stopping the emulator", log)

    def test_clients_that_come_and_go_leave_no_traceback_in_the_emulator_log(self):
        process = self.start()
        for sent in (b"", b"CN", HEADER.pack(b"CNXN", 1, OFFER, 0, 0, 9)):
            client = self.connect()
            client.sendall(sent)
            client.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            client.close()
        self.connect().sendall(HEADER.pack(b"CNXN", 1, OFFER, 0, 0, 9))
        process.kill()
        process.wait()
        self.assertEqual((self.state / "emulator.log").read_text(), "")


if __name__ == "__main__":
    unittest.main()
