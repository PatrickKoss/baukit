"""Print COUNT different free ports on 127.0.0.1, separated by spaces.

Docker and the kernel hand out ports from the ephemeral range, which starts at 32768 on Linux and at
49152 on macOS. A port from that range can be gone by the time the caller binds it, so these come
from below it.
"""

import random
import socket
import sys

CANDIDATES = range(20000, 25000)


def is_free(port: int) -> bool:
    with socket.socket() as probe:
        try:
            probe.bind(("127.0.0.1", port))
        except OSError:
            return False
        return True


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
