"""Joins a container without a network to the test services on the loopback address of its host.

Usage: android-apksim-relay.py device|host FOLDER SECONDS PORT...

FOLDER is shared by two containers. `device` runs in the one without a network. It listens on each
PORT of its loopback address and passes every connection to the Unix socket of that port in FOLDER.
`host` runs in the one that shares the network of the host. It listens on those sockets and passes
every connection to the same PORT of the host's loopback address. So the device reaches the named
ports and nothing else. Each side writes `<side>.ready` into FOLDER once it listens, and ends after
SECONDS.
"""

import asyncio
import signal
import sys
from pathlib import Path

LOOPBACK = "127.0.0.1"
CHUNK = 65536


async def copy(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
    try:
        while data := await reader.read(CHUNK):
            writer.write(data)
            await writer.drain()
        writer.write_eof()
    except OSError:
        writer.transport.abort()


async def join(client, server) -> None:
    await asyncio.gather(copy(client[0], server[1]), copy(server[0], client[1]))
    for _, writer in (client, server):
        writer.close()


async def listen(side: str, folder: Path, port: int) -> asyncio.Server:
    path = folder / f"{port}.sock"

    async def connected(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            if side == "device":
                server = await asyncio.open_unix_connection(path)
            else:
                server = await asyncio.open_connection(LOOPBACK, port)
        except OSError:
            writer.transport.abort()
            return
        await join((reader, writer), server)

    if side == "device":
        return await asyncio.start_server(connected, LOOPBACK, port)
    return await asyncio.start_unix_server(connected, path)


async def main(side: str, folder: Path, ports: list[int]) -> None:
    servers = [await listen(side, folder, port) for port in ports]
    (folder / f"{side}.ready").touch()
    await asyncio.gather(*(server.serve_forever() for server in servers))
    await asyncio.Event().wait()


if __name__ == "__main__":
    side, folder, seconds, *ports = sys.argv[1:]
    if side not in ("device", "host"):
        sys.exit(__doc__)
    signal.alarm(int(seconds))
    asyncio.run(main(side, Path(folder), sorted({int(port) for port in ports})))
