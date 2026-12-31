from __future__ import annotations

import re
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import playwright_stack


def docker_info(security_options: str):
    return subprocess.CompletedProcess([], 0, stdout=security_options, stderr="")


class StackImageTest(unittest.TestCase):
    def test_the_image_is_the_pin_of_generated_products_and_names_it_in_its_tag(self) -> None:
        digest = "ab12" * 16
        with tempfile.TemporaryDirectory() as directory:
            pins = Path(directory) / "playwright-pins.txt"
            pins.write_text(
                f"{{% if context.web %}}image example.com/playwright:v9.8.7-noble@sha256:{digest}\n"
                "playwright-core-sha256 00{% endif %}\n"
            )
            with patch.object(playwright_stack, "PLAYWRIGHT_PINS", pins):
                yaml = playwright_stack.stack_image_yaml()
        self.assertIn(f"FROM example.com/playwright:v9.8.7-noble@sha256:{digest}\n", yaml)
        self.assertIn("image: localhost/baukit-playwright-python:v9.8.7-ab12ab12ab12-3.", yaml)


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
