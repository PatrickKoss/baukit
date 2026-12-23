from __future__ import annotations

import re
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


class StackImageTest(unittest.TestCase):
    def test_the_build_asks_no_package_archive(self) -> None:
        service = playwright_stack.stack_image_yaml()
        self.assertNotIn("apt", service)
        sources = re.findall(r"(?:FROM |--from=)(\S+)", service)
        self.assertEqual(len(sources), 2)
        for source in sources:
            self.assertRegex(source, r"@sha256:[0-9a-f]{64}$")


if __name__ == "__main__":
    unittest.main()
