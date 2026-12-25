"""The Playwright image for compose services that run a Python script of this repository.

Playwright's images ship without Python since 1.66.0, so the service builds a local image that
copies Python from its pinned image into the pinned Playwright image. The build asks no package
archive, whose index can name packages the archive no longer has. The Python image needs a
distribution with a glibc no newer than the one of the Playwright image.
"""

from __future__ import annotations

import os
from pathlib import Path

from process_runner import run_process

PLAYWRIGHT_IMAGE = (
    "mcr.microsoft.com/playwright:v1.66.1-noble"
    "@sha256:6e51ecafc37cbc4a35e851b5610767561f89e7f0de7d2e91032b74a24f854199"
)
PYTHON_IMAGE = (
    "docker.io/library/python:3.15.3-slim-bookworm"
    "@sha256:d774b04182cb28e408cc2857045ca7de23fcd4e813e901ea7c7038c0f43c8017"
)
DOCKER_RETRY = ("bash", str(Path(__file__).resolve().with_name("docker-retry.sh")))
STACK_IMAGE = "localhost/baukit-playwright-python:v1.66.1-6e51ecafc37c-3.15.3-d774b04182cb"


def stack_image_yaml(indent: str = "    ") -> str:
    """The `image` and `build` keys of a compose service, indented for a service body."""
    lines = [
        f"image: {STACK_IMAGE}",
        "pull_policy: build",
        "build:",
        "  dockerfile_inline: |",
        f"    FROM {PLAYWRIGHT_IMAGE}",
        f"    COPY --from={PYTHON_IMAGE} /usr/local /usr/local",
        "    RUN ldconfig",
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
