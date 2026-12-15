from __future__ import annotations

import subprocess
import unittest
from unittest.mock import patch

import playwright_stack


def docker_info(security_options: str):
    return subprocess.CompletedProcess([], 0, stdout=security_options, stderr="")


class ContainerUserTest(unittest.TestCase):
    def test_rootless_docker_runs_the_service_as_root(self) -> None:
        with patch.object(
            playwright_stack,
            "run_process",
            return_value=docker_info('["name=seccomp,profile=builtin","name=rootless"]'),
        ):
            self.assertEqual(playwright_stack.container_user(), "0:0")

    def test_rootful_docker_runs_the_service_as_the_caller(self) -> None:
        with (
            patch.object(
                playwright_stack,
                "run_process",
                return_value=docker_info('["name=seccomp,profile=builtin"]'),
            ),
            patch.object(playwright_stack.os, "getuid", return_value=1234),
            patch.object(playwright_stack.os, "getgid", return_value=567),
        ):
            self.assertEqual(playwright_stack.container_user(), "1234:567")


if __name__ == "__main__":
    unittest.main()
