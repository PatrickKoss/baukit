"""The Playwright image for compose services that run a Python script of this repository.

Playwright's images ship without Python since 1.66.0, so the service builds a local image that
adds the distribution's python3 on top of the pinned Playwright image.
"""

from __future__ import annotations

import os

from process_runner import run_process

PLAYWRIGHT_IMAGE = (
    "mcr.microsoft.com/playwright:v1.66.0-noble"
    "@sha256:34fd38488e4367bb217f88795119f8f07eb2822ee8684d7f24d3430945319bbe"
)
STACK_IMAGE = "localhost/baukit-playwright-python:v1.66.0-34fd38488e43"


def stack_image_yaml(indent: str = "    ") -> str:
    """The `image` and `build` keys of a compose service, indented for a service body."""
    lines = [
        f"image: {STACK_IMAGE}",
        "pull_policy: build",
        "build:",
        "  dockerfile_inline: |",
        f"    FROM {PLAYWRIGHT_IMAGE}",
        "    RUN apt-get update \\",
        "      && apt-get install --yes --no-install-recommends python3 \\",
        "      && rm -rf /var/lib/apt/lists/*",
    ]
    return "".join(f"{indent}{line}\n" for line in lines)


def container_user() -> str:
    """The `user` for a service that writes the checkout.

    Rootless Docker maps root in the container to the user who runs it; another user there could
    not write the checkout.
    """
    security = run_process(
        ["docker", "info", "--format", "{{json .SecurityOptions}}"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    if "rootless" in security:
        return "0:0"
    return f"{os.getuid()}:{os.getgid()}"
