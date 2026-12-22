#!/usr/bin/env python3
"""Runs a command in a private loopback network that still reaches chosen ports of the host.

    loopback_relay.py --port 8080 --port 9080 -- COMMAND [ARGUMENT ...]

Chromium aborts requests with ERR_NETWORK_CHANGED when Docker creates or removes a network on the
host. scripts/with-loopback-network.sh keeps a browser away from that, and from every service on the
host too. This script carries the named ports through Unix sockets, which cross network namespaces.
The exit status is the command's, or 128 plus the signal's number after SIGINT and SIGTERM.

The relay inside the namespace reads a pipe whose other end only the outer relay holds. It ends the
command when that pipe closes, so nothing stays behind when the outer relay is killed.
"""

from __future__ import annotations

import argparse
import asyncio
import os
import shutil
import signal
import sys
import tempfile
from collections.abc import Awaitable, Callable
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NAMESPACE = ROOT / "scripts/with-loopback-network.sh"
HOST = "127.0.0.1"
CHUNK = 65536
# The outer relay waits longer, because the inner one ends the command within its own grace.
COMMAND_GRACE_SECONDS = 5
NAMESPACE_GRACE_SECONDS = 10

Streams = tuple[asyncio.StreamReader, asyncio.StreamWriter]
Connect = Callable[[], Awaitable[Streams]]


async def pump(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
    """Copies one direction and passes the end of the stream on."""
    try:
        while data := await reader.read(CHUNK):
            writer.write(data)
            await writer.drain()
        writer.write_eof()
    except OSError:
        writer.close()


def relay_to(connect: Connect) -> Callable[..., Awaitable[None]]:
    async def handle(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            upstream_reader, upstream_writer = await connect()
        except OSError:
            writer.close()
            return
        await asyncio.gather(pump(reader, upstream_writer), pump(upstream_reader, writer))
        upstream_writer.close()
        writer.close()

    return handle


def socket_path(directory: Path, port: int) -> str:
    return str(directory / f"{port}.sock")


async def serve_host(directory: Path, ports: list[int]) -> None:
    for port in ports:
        connect = relay_to(lambda port=port: asyncio.open_connection(HOST, port))
        await asyncio.start_unix_server(connect, socket_path(directory, port))


async def serve_namespace(directory: Path, ports: list[int]) -> None:
    for port in ports:
        path = socket_path(directory, port)
        connect = relay_to(lambda path=path: asyncio.open_unix_connection(path))
        await asyncio.start_server(connect, HOST, port)


def stop_request(lifeline: int | None = None) -> asyncio.Future[int]:
    """Resolves with the signal to end by: one that arrived, or SIGTERM once the lifeline closed."""
    loop = asyncio.get_running_loop()
    request: asyncio.Future[int] = loop.create_future()

    def stop(number: int) -> None:
        if not request.done():
            request.set_result(number)

    for number in (signal.SIGINT, signal.SIGTERM):
        loop.add_signal_handler(number, stop, number)
    if lifeline is not None:

        def closed() -> None:
            loop.remove_reader(lifeline)
            stop(signal.SIGTERM)

        loop.add_reader(lifeline, closed)
    return request


async def exits_within(process: asyncio.subprocess.Process, seconds: float) -> bool:
    try:
        await asyncio.wait_for(process.wait(), seconds)
    except TimeoutError:
        return False
    return True


async def status_of(process: asyncio.subprocess.Process, request: asyncio.Future[int]) -> int:
    """Waits for the process or a stop request, whichever comes first."""
    exited = asyncio.ensure_future(process.wait())
    await asyncio.wait({exited, request}, return_when=asyncio.FIRST_COMPLETED)
    if not exited.done():
        exited.cancel()
        return 128 + request.result()
    status = exited.result()
    return status if status >= 0 else 128 - status


def signal_group(process: asyncio.subprocess.Process, number: int) -> None:
    try:
        os.killpg(process.pid, number)
    except ProcessLookupError:
        return


async def inside(directory: Path, ports: list[int], lifeline: int, command: list[str]) -> int:
    request = stop_request(lifeline)
    await serve_namespace(directory, ports)
    process = await asyncio.create_subprocess_exec(*command, start_new_session=True)
    status = await status_of(process, request)
    if request.done():
        signal_group(process, signal.SIGTERM)
        await exits_within(process, COMMAND_GRACE_SECONDS)
        signal_group(process, signal.SIGKILL)
        shutil.rmtree(directory, ignore_errors=True)
    return status


async def outside(ports: list[int], command: list[str]) -> int:
    request = stop_request()
    with tempfile.TemporaryDirectory(prefix="loopback-relay-", ignore_cleanup_errors=True) as name:
        await serve_host(Path(name), ports)
        lifeline, held_end = os.pipe()
        flags = [flag for port in ports for flag in ("--port", str(port))]
        script = [sys.executable, str(Path(__file__).resolve()), "--sockets", name]
        script += ["--lifeline", str(lifeline), *flags]
        process = await asyncio.create_subprocess_exec(
            "sh", str(NAMESPACE), *script, "--", *command, pass_fds=(lifeline,)
        )
        os.close(lifeline)
        status = await status_of(process, request)
        os.close(held_end)
        if not await exits_within(process, NAMESPACE_GRACE_SECONDS):
            process.kill()
            await process.wait()
        return status


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, action="append", required=True, dest="ports")
    parser.add_argument("--sockets", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--lifeline", type=int, help=argparse.SUPPRESS)
    parser.add_argument("command", nargs="+")
    args = parser.parse_args()
    if args.sockets is not None:
        return asyncio.run(inside(args.sockets, args.ports, args.lifeline, args.command))
    return asyncio.run(outside(args.ports, args.command))


if __name__ == "__main__":
    sys.exit(main())
