"""Relays an emulator's adb port and lowers the payload size that adb clients offer.

Usage: android-adb-relay.py CONSOLE_PORT EMULATOR_PID, started by android-emulator.sh.

The guest kernel copies every packet that adbd sends into one contiguous buffer. A client that
offers 1 MiB payloads gets 64 KiB packets, which need 128 KiB of contiguous guest memory. A guest
that has run for a while often has none, the write fails with ENOMEM, and adbd drops the
connection with every stream on it. adbd never sends more than the client offers, so the relay
lowers the offer to a size the kernel can always serve.

The relay owns the adb port that belongs to the console port, and the emulator gets a private one.
It prints that private port and the port on which it takes the emulator's reports to the adb
server, then relays until the emulator is gone.
"""

import ctypes
import errno
import os
import signal
import socket
import struct
import sys
import threading
import time

LOOPBACK = "127.0.0.1"
CONNECT = b"CNXN"
HEADER = struct.Struct("<4s5I")
MAX_PAYLOAD = 16 * 1024
CHUNK = 64 * 1024
PRIVATE_PORT_OFFSET = 20000
LAST_PORT = 65535
DEFAULT_ADB_SERVER_PORT = 5037
ADB_SERVER_PORT_SETTING = "ANDROID_ADB_SERVER_PORT"
SERVER_TIMEOUT = 5.0
PARENT_POLL_INTERVAL = 0.1
PR_SET_PDEATHSIG = 1


def private_port(adb_port: int) -> int:
    port = adb_port + PRIVATE_PORT_OFFSET
    return port if port <= LAST_PORT else adb_port - PRIVATE_PORT_OFFSET


def bound_socket(port: int) -> socket.socket:
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind((LOOPBACK, port))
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
        pass
    finally:
        for end in (source, target):
            try:
                end.shutdown(socket.SHUT_RDWR)
            except OSError as error:
                if error.errno not in (errno.ENOTCONN, errno.EBADF):
                    raise


def relay(client: socket.socket, emulator_port: int) -> None:
    with client:
        try:
            emulator = socket.create_connection((LOOPBACK, emulator_port))
        except OSError:
            return
        with emulator:
            for end in (client, emulator):
                end.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            replies = threading.Thread(target=copy, args=(emulator, client), daemon=True)
            replies.start()
            try:
                emulator.sendall(limit_offer(read_exactly(client, HEADER.size)))
            except OSError:
                client.shutdown(socket.SHUT_RDWR)
            copy(client, emulator)
            replies.join()


def serve(listener: socket.socket, emulator_port: int) -> None:
    while True:
        client, _ = listener.accept()
        threading.Thread(target=relay, args=(client, emulator_port), daemon=True).start()


def announce(adb_port: int, server_port: int) -> None:
    """Tells the adb server about the relay's port, as the emulator does for its own."""
    message = f"host:emulator:{adb_port}".encode()
    try:
        with socket.create_connection((LOOPBACK, server_port), SERVER_TIMEOUT) as server:
            server.sendall(b"%04x%b" % (len(message), message))
    except OSError:
        return


def forward_announcements(
    announcements: socket.socket, listener: socket.socket, emulator_port: int, server_port: int
) -> None:
    """Opens the relay when the emulator reports a running adbd, and passes each report on."""
    adb_port = listener.getsockname()[1]
    serving = False
    while True:
        report, _ = announcements.accept()
        report.close()
        if not serving:
            listener.listen()
            threading.Thread(target=serve, args=(listener, emulator_port), daemon=True).start()
            serving = True
        announce(adb_port, server_port)


def run_relay(
    announcements: socket.socket,
    listener: socket.socket,
    emulator_port: int,
    server_port: int,
    emulator_pid: int,
) -> None:
    if sys.platform == "linux":
        ctypes.CDLL(None).prctl(PR_SET_PDEATHSIG, signal.SIGKILL)
    threading.Thread(
        target=forward_announcements,
        args=(announcements, listener, emulator_port, server_port),
        daemon=True,
    ).start()
    while os.getppid() == emulator_pid:
        time.sleep(PARENT_POLL_INTERVAL)


def main() -> int:
    console_port, emulator_pid = int(sys.argv[1]), int(sys.argv[2])
    adb_port = console_port + 1
    emulator_port = private_port(adb_port)
    try:
        listener = bound_socket(adb_port)
        bound_socket(emulator_port).close()
    except OSError as error:
        print(
            f"qa: ports {adb_port} and {emulator_port} of emulator-{console_port} must be free:"
            f" {error}",
            file=sys.stderr,
        )
        return 1
    announcements = bound_socket(0)
    announcements.listen()
    server_port = int(os.environ.get(ADB_SERVER_PORT_SETTING) or DEFAULT_ADB_SERVER_PORT)
    print(emulator_port, announcements.getsockname()[1], flush=True)
    run_relay(announcements, listener, emulator_port, server_port, emulator_pid)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
