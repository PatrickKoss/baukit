"""The Playwright image for compose services that run a Python script of this repository.

Playwright's images ship without Python since 1.66.0, so the service builds a local image that
adds the distribution's python3 on top of the pinned Playwright image.
"""

from __future__ import annotations

PLAYWRIGHT_IMAGE = (
    "mcr.microsoft.com/playwright:v1.66.0-noble"
    "@sha256:34fd38488e4367bb217f88795119f8f07eb2822ee8684d7f24d3430945319bbe"
)
STACK_IMAGE = "localhost/baukit-playwright-python:v1.66.0-34fd38488e43"


def stack_image_yaml(indent: str = "    ") -> str:
    """The `image` and `build` keys of a compose service, indented for a service body."""
    lines = [
        f"image: {STACK_IMAGE}",
        "build:",
        "  dockerfile_inline: |",
        f"    FROM {PLAYWRIGHT_IMAGE}",
        "    RUN apt-get update \\",
        "      && apt-get install --yes --no-install-recommends python3 \\",
        "      && rm -rf /var/lib/apt/lists/*",
    ]
    return "".join(f"{indent}{line}\n" for line in lines)
