"""Print ports for a test stack: the ones Docker published, or free ones for processes on the host.

Let Docker choose the port of a container (`ports: ["127.0.0.1::8080"]` in the compose file) and ask
for it with `container`. A probe on the host cannot answer for a container: a rootless daemon binds
in a network namespace of its own, where outgoing connections use ports from 11000 to 19999.
"""

from __future__ import annotations

import argparse
import errno
import random
import socket
import sys

from process_runner import run_process

# Outside the outgoing ports of a rootless Docker daemon, the ephemeral ports of the host, and
# 20000 to 24999, which the test cluster of baukit uses.
HOST_PORTS = range(25000, 28000)


# A host without IPv6 has no `::1`, so nothing can hold a port there.
NO_SUCH_ADDRESS = {errno.EADDRNOTAVAIL, errno.EAFNOSUPPORT}


class PortError(Exception):
    pass


def container_port(service: str, port: int) -> int:
    """The host port of a published container port. The COMPOSE_* variables choose the project."""
    result = run_process(
        ["docker", "compose", "port", service, str(port)],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise PortError(f"docker compose port {service} {port} failed: {result.stderr.strip()}")
    published = result.stdout.strip().rpartition(":")[2]
    if not published.isdecimal() or int(published) == 0:
        raise PortError(f"{service} publishes no host port for {port}: {result.stdout.strip()!r}")
    return int(published)


def can_bind(family: socket.AddressFamily, host: str, port: int) -> bool:
    try:
        with socket.socket(family) as probe:
            probe.bind((host, port))
    except OSError as error:
        return error.errno in NO_SUCH_ADDRESS
    return True


def is_free(port: int) -> bool:
    """Whether no other program answers on the port. Browsers ask `::1` first for `localhost`."""
    return can_bind(socket.AF_INET, "", port) and can_bind(socket.AF_INET6, "::1", port)


def free_ports(count: int, candidates: range = HOST_PORTS) -> list[int]:
    ports: list[int] = []
    for port in random.sample(candidates, len(candidates)):
        if len(ports) == count:
            break
        if is_free(port):
            ports.append(port)
    if len(ports) < count:
        raise PortError(f"fewer than {count} free ports from {candidates[0]} to {candidates[-1]}")
    return ports


def main(arguments: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    container = commands.add_parser("container", help="the host port of a compose service")
    container.add_argument("service")
    container.add_argument("port", type=int)
    host = commands.add_parser("host", help="free ports for processes on the host")
    host.add_argument("count", type=int, nargs="?", default=1)
    options = parser.parse_args(arguments)
    try:
        if options.command == "container":
            print(container_port(options.service, options.port))
        else:
            print(*free_ports(options.count))
    except PortError as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
