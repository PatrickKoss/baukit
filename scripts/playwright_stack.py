"""The Playwright image for compose services that run a Python script of this repository.

Playwright's images ship without Python since 1.66.0, so the service builds a local image that
copies Python from its pinned image into the pinned Playwright image. The build asks no package
archive, whose index can name packages the archive no longer has. The Python image needs a
distribution with a glibc no newer than the one of the Playwright image.
"""

from __future__ import annotations

import os
import re
from pathlib import Path

from process_runner import run_process

PYTHON_IMAGE = (
    "docker.io/library/python:3.15.3-slim-bookworm"
    "@sha256:d774b04182cb28e408cc2857045ca7de23fcd4e813e901ea7c7038c0f43c8017"
)
PLAYWRIGHT_PINS = (
    Path(__file__).resolve().parents[1] / "templates/common/scripts/playwright-pins.txt"
)
DOCKER_RETRY = ("bash", str(Path(__file__).resolve().with_name("docker-retry.sh")))
IMAGE_PIN = re.compile(r"\S+:(?P<version>v?[0-9.]+)\S*@sha256:(?P<digest>[0-9a-f]{64})")
SHORT_DIGEST = 12


def playwright_image() -> str:
    """The image that generated products pin, so one line changes both."""
    pins = PLAYWRIGHT_PINS.read_text(encoding="utf-8")
    found = re.search(rf"(?<=image ){IMAGE_PIN.pattern}", pins)
    if found is None:
        raise SystemExit(f"{PLAYWRIGHT_PINS} pins no image by version and digest")
    return found[0]


def short_pin(image: str) -> str:
    pin = IMAGE_PIN.fullmatch(image)
    if pin is None:
        raise SystemExit(f"{image} is not pinned by version and digest")
    return f"{pin['version']}-{pin['digest'][:SHORT_DIGEST]}"


def stack_image_yaml(indent: str = "    ") -> str:
    """The `image` and `build` keys of a compose service, indented for a service body."""
    playwright = playwright_image()
    tag = f"{short_pin(playwright)}-{short_pin(PYTHON_IMAGE)}"
    lines = [
        f"image: localhost/baukit-playwright-python:{tag}",
        "pull_policy: build",
        "build:",
        "  dockerfile_inline: |",
        f"    FROM {playwright}",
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
