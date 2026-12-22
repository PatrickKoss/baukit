#!/usr/bin/env python3
"""Runs a command in a private loopback network that still reaches chosen ports of the host.

    loopback_relay.py --port 8080 --port 9080 -- COMMAND [ARGUMENT ...]

Chromium aborts requests with ERR_NETWORK_CHANGED when Docker creates or removes a network on the
host. scripts/with-loopback-network.sh keeps a browser away from that, and from every service on the
host too. This script carries the named ports through Unix sockets, which cross network namespaces.
The exit status is the command's.
"""

from __future__ import annotations

import argparse
import asyncio
import sys
import tempfile
from collections.abc import Awaitable, Callable
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NAMESPACE = ROOT / "scripts/with-loopback-network.sh"
HOST = "127.0.0.1"
CHUNK = 65536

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


async def run(command: list[str]) -> int:
    process = await asyncio.create_subprocess_exec(*command)
    status = await process.wait()
    return status if status >= 0 else 128 - status


async def inside(directory: Path, ports: list[int], command: list[str]) -> int:
    await serve_namespace(directory, ports)
    return await run(command)


async def outside(ports: list[int], command: list[str]) -> int:
    with tempfile.TemporaryDirectory(prefix="loopback-relay-") as name:
        await serve_host(Path(name), ports)
        flags = [flag for port in ports for flag in ("--port", str(port))]
        script = [sys.executable, str(Path(__file__).resolve()), "--sockets", name, *flags]
        return await run(["sh", str(NAMESPACE), *script, "--", *command])


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, action="append", required=True, dest="ports")
    parser.add_argument("--sockets", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("command", nargs="+")
    args = parser.parse_args()
    if args.sockets is not None:
        return asyncio.run(inside(args.sockets, args.ports, args.command))
    return asyncio.run(outside(args.ports, args.command))


if __name__ == "__main__":
    sys.exit(main())
