"""Relays an emulator's adb port and lowers the payload size that adb clients offer.

Usage: android-adb-relay.py CONSOLE_PORT EMULATOR_PID, started by android-emulator.sh.

The guest kernel copies every packet that adbd sends into one contiguous buffer. A client that
offers 1 MiB payloads gets 64 KiB packets, which need 128 KiB of contiguous guest memory. A guest
that has run for a while often has none, the write fails with ENOMEM, and adbd drops the
connection with every stream on it. adbd never sends more than the client offers, so the relay
lowers the offer to a size the kernel can always serve.

The relay owns the adb port that belongs to the console port, and the emulator gets a private one.
The relay also is the adb server that the emulator and the adb commands it runs connect to. There it
replaces the private port in every request with the public one and passes the request on to the real
server. Holding that port keeps a second relay for the same console port from starting.

Prints the private port and the server port, then relays until the emulator is gone.
"""

import contextlib
import ctypes
import os
import re
import signal
import socket
import struct
import sys
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass

LOOPBACK = "127.0.0.1"
CONNECT = b"CNXN"
HEADER = struct.Struct("<4s5I")
MAX_PAYLOAD = 16 * 1024
CHUNK = 64 * 1024
PRIVATE_PORT_OFFSET = 20000
SERVER_PORT_OFFSET = 10000
LAST_PORT = 65535
DEFAULT_ADB_SERVER_PORT = 5037
ADB_SERVER_PORT_SETTING = "ANDROID_ADB_SERVER_PORT"
SERVER_TIMEOUT = 5.0
REQUEST_LENGTH_DIGITS = 4
REPORT = "host:emulator:"
PARENT_POLL_INTERVAL = 0.1
PR_SET_PDEATHSIG = 1


@dataclass(frozen=True)
class Ports:
    console: int
    real_server: int

    @property
    def adb(self) -> int:
        return self.console + 1

    @property
    def private(self) -> int:
        port = self.adb + PRIVATE_PORT_OFFSET
        return port if port <= LAST_PORT else self.adb - PRIVATE_PORT_OFFSET

    @property
    def server(self) -> int:
        port = self.adb + SERVER_PORT_OFFSET
        return port if port <= LAST_PORT else self.adb - SERVER_PORT_OFFSET


def bound_socket(port: int) -> socket.socket:
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        listener.bind((LOOPBACK, port))
    except OSError as error:
        listener.close()
        raise OSError(error.errno, f"port {port}: {error.strerror}") from error
    return listener


def read_exactly(source: socket.socket, size: int) -> bytes:
    data = b""
    while len(data) < size:
        part = source.recv(size - len(data))
        if not part:
            return data
        data += part
    return data


def limit_offer(header: bytes) -> bytes:
    """Lowers the payload size in a CNXN header; every other header stays as it is."""
    if len(header) < HEADER.size:
        return header
    command, version, max_payload, *rest = HEADER.unpack(header)
    if command != CONNECT:
        return header
    return HEADER.pack(command, version, min(max_payload, MAX_PAYLOAD), *rest)


def copy(source: socket.socket, target: socket.socket) -> None:
    try:
        while data := source.recv(CHUNK):
            target.sendall(data)
    except OSError:
        return


def forward(source: socket.socket, target: socket.socket) -> None:
    """Copies until either side ends, then ends both, which wakes the thread that copies back."""
    copy(source, target)
    for end in (source, target):
        with contextlib.suppress(OSError):
            end.shutdown(socket.SHUT_RDWR)


def join(client: socket.socket, server: socket.socket, greeting: bytes) -> None:
    """Sends the greeting to the server, then copies both ways until either side ends."""
    for end in (client, server):
        end.settimeout(None)
        end.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    try:
        server.sendall(greeting)
    except OSError:
        return
    replies = threading.Thread(target=forward, args=(server, client), daemon=True)
    replies.start()
    forward(client, server)
    replies.join()


def relay(client: socket.socket, ports: Ports) -> None:
    with client:
        try:
            emulator = socket.create_connection((LOOPBACK, ports.private))
        except OSError:
            return
        with emulator:
            try:
                header = read_exactly(client, HEADER.size)
            except OSError:
                return
            join(client, emulator, limit_offer(header))


def accept_forever(listener: socket.socket, handle: Callable[[socket.socket], None]) -> None:
    while True:
        client, _ = listener.accept()
        threading.Thread(target=handle, args=(client,), daemon=True).start()


def read_request(client: socket.socket) -> str:
    length = read_exactly(client, REQUEST_LENGTH_DIGITS)
    return read_exactly(client, int(length, 16)).decode() if length else ""


def with_length(request: str) -> bytes:
    message = request.encode()
    return b"%04x%b" % (len(message), message)


class Announcements:
    """The adb server of the emulator. Opens the relay when the emulator reports a running adbd."""

    def __init__(self, ports: Ports, listener: socket.socket, emulator_pid: int):
        self.ports = ports
        self.emulator_pid = emulator_pid
        self.listener = listener
        self.opened = False
        self.guard = threading.Lock()

    def open_relay(self) -> None:
        with self.guard:
            if self.opened:
                return
            self.opened = True
        try:
            self.listener.listen()
        except OSError as error:
            stop_emulator(error, self.emulator_pid)
            return
        run_or_stop_emulator(
            lambda: accept_forever(self.listener, lambda client: relay(client, self.ports)),
            self.emulator_pid,
        )

    def public(self, request: str) -> str:
        """The request with the serial that the real server knows the emulator by."""
        return re.sub(rf"\bemulator-{self.ports.private - 1}\b", self.serial, request)

    @property
    def serial(self) -> str:
        return f"emulator-{self.ports.console}"

    def handle(self, client: socket.socket) -> None:
        with client:
            client.settimeout(SERVER_TIMEOUT)
            try:
                request = read_request(client)
            except (OSError, ValueError):
                return
            if request.startswith(REPORT):
                self.open_relay()
                request = f"{REPORT}{self.ports.adb}"
            try:
                server = socket.create_connection(
                    (LOOPBACK, self.ports.real_server), SERVER_TIMEOUT
                )
            except OSError:
                return
            with server:
                join(client, server, with_length(self.public(request)))


def run_or_stop_emulator(work: Callable[[], None], emulator_pid: int) -> None:
    """Runs the work in a thread. Without it no adb client reaches the emulator, so when it fails,
    the emulator ends too and its starter sees that."""

    def run() -> None:
        try:
            work()
        except OSError as error:
            stop_emulator(error, emulator_pid)

    threading.Thread(target=run, daemon=True).start()


def stop_emulator(error: OSError, emulator_pid: int) -> None:
    print(f"qa: the adb relay failed, stopping the emulator: {error}", file=sys.stderr, flush=True)
    if os.getppid() == emulator_pid:
        os.kill(emulator_pid, signal.SIGTERM)


def main() -> int:
    console_port, emulator_pid = int(sys.argv[1]), int(sys.argv[2])
    ports = Ports(
        console_port, int(os.environ.get(ADB_SERVER_PORT_SETTING) or DEFAULT_ADB_SERVER_PORT)
    )
    try:
        server = bound_socket(ports.server)
        server.listen()
        listener = bound_socket(ports.adb)
        bound_socket(ports.private).close()
    except OSError as error:
        print(
            f"qa: ports {ports.adb}, {ports.server} and {ports.private} of"
            f" emulator-{console_port} must be free: {error}",
            file=sys.stderr,
        )
        return 1
    if sys.platform == "linux":
        ctypes.CDLL(None).prctl(PR_SET_PDEATHSIG, signal.SIGKILL)
    announcements = Announcements(ports, listener, emulator_pid)
    run_or_stop_emulator(lambda: accept_forever(server, announcements.handle), emulator_pid)
    print(ports.private, ports.server, flush=True)
    while os.getppid() == emulator_pid:
        time.sleep(PARENT_POLL_INTERVAL)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
