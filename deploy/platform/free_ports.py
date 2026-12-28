"""Print COUNT different ports that are free on 127.0.0.1 and ::1, separated by spaces.

Docker and the kernel hand out ports from the ephemeral range, which starts at 32768 on Linux and at
49152 on macOS. A port from that range can be gone by the time the caller binds it, so these come
from below it.
"""

import errno
import random
import socket
import sys

CANDIDATES = range(20000, 25000)
# A host without IPv6 has no `::1`, so nothing can hold a port there.
NO_SUCH_ADDRESS = {errno.EADDRNOTAVAIL, errno.EAFNOSUPPORT}


def can_bind(family: socket.AddressFamily, host: str, port: int) -> bool:
    try:
        with socket.socket(family) as probe:
            probe.bind((host, port))
    except OSError as error:
        return error.errno in NO_SUCH_ADDRESS
    return True


def is_free(port: int) -> bool:
    """Whether no other program answers on the port. Browsers ask `::1` first for `localhost`."""
    return can_bind(socket.AF_INET, "127.0.0.1", port) and can_bind(socket.AF_INET6, "::1", port)


def free_ports(count: int) -> list[int]:
    ports: list[int] = []
    for port in random.sample(CANDIDATES, len(CANDIDATES)):
        if len(ports) == count:
            break
        if is_free(port):
            ports.append(port)
    if len(ports) < count:
        raise SystemExit(f"ERROR: fewer than {count} free ports in {CANDIDATES}")
    return ports


if __name__ == "__main__":
    print(*free_ports(int(sys.argv[1])))
