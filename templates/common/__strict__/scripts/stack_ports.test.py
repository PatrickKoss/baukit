import errno
import os
import socket
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import stack_ports
from process_runner import run_process

SCRIPTS = Path(__file__).resolve().parent
FAKE_DOCKER = """#!/bin/sh
echo "$COMPOSE_PROJECT_NAME: $*" > "$CALLS"
printf '%s' "$ANSWER"
[ -n "$ANSWER" ] || { echo "no such service: api" >&2; exit 1; }
"""


class ContainerPortTests(unittest.TestCase):
    def ask(self, answer):
        with tempfile.TemporaryDirectory() as directory:
            docker = Path(directory) / "docker"
            docker.write_text(FAKE_DOCKER)
            docker.chmod(0o755)
            calls = Path(directory) / "calls"
            result = run_process(
                [sys.executable, str(SCRIPTS / "stack_ports.py"), "container", "api", "8080"],
                capture_output=True,
                text=True,
                check=False,
                env={
                    **os.environ,
                    "PATH": f"{directory}{os.pathsep}{os.environ['PATH']}",
                    "COMPOSE_PROJECT_NAME": "stack",
                    "CALLS": str(calls),
                    "ANSWER": answer,
                },
            )
            self.assertEqual(calls.read_text(), "stack: compose port api 8080\n")
        return result

    def test_the_port_docker_chose_is_printed(self):
        for answer in ("127.0.0.1:32771\n", "[::1]:32771\n"):
            with self.subTest(answer=answer):
                result = self.ask(answer)
                self.assertEqual((result.returncode, result.stdout), (0, "32771\n"))

    def test_a_port_that_is_not_published_fails(self):
        result = self.ask(":0\n")
        self.assertEqual((result.returncode, result.stdout), (1, ""))
        self.assertIn("api publishes no host port for 8080", result.stderr)

    def test_the_error_of_docker_is_shown(self):
        result = self.ask("")
        self.assertEqual((result.returncode, result.stdout), (1, ""))
        self.assertIn("no such service: api", result.stderr)


class HostPortTests(unittest.TestCase):
    def test_the_ports_differ_and_stay_in_the_range_of_test_stacks(self):
        ports = stack_ports.free_ports(50)
        self.assertEqual(len(set(ports)), 50)
        self.assertGreaterEqual(min(ports), 25000)
        self.assertLessEqual(max(ports), 27999)

    def test_a_port_in_use_is_left_out(self):
        for family, host in ((socket.AF_INET, "127.0.0.1"), (socket.AF_INET6, "::1")):
            with self.subTest(host=host), socket.socket(family) as used:
                used.bind((host, 0))
                port = used.getsockname()[1]
                with self.assertRaisesRegex(stack_ports.PortError, "fewer than 1 free ports"):
                    stack_ports.free_ports(1, range(port, port + 1))

    def test_a_host_without_ipv6_still_has_free_ports(self):
        create = socket.socket

        def without_ipv6(family=socket.AF_INET, *arguments):
            if family == socket.AF_INET6:
                raise OSError(errno.EAFNOSUPPORT, "Address family not supported by protocol")
            return create(family, *arguments)

        with mock.patch.object(socket, "socket", without_ipv6):
            self.assertEqual(len(stack_ports.free_ports(1)), 1)


if __name__ == "__main__":
    unittest.main()
