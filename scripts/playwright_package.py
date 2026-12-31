"""A small playwright-core package with its pins, for tests of the Keycloak theme runner."""

from __future__ import annotations

import hashlib
import io
import tarfile
from pathlib import Path

BROWSER_IMAGE = "playwright:v1.2.3-noble@sha256:0"
PLAYWRIGHT_ARCHIVE = ".tools/playwright-core-1.2.3.tgz"


def write_playwright(root: Path) -> None:
    archive = root / PLAYWRIGHT_ARCHIVE
    archive.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(archive, "w:gz") as package:
        package.addfile(tarfile.TarInfo("package/index.js"), io.BytesIO())
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    pins = f"image {BROWSER_IMAGE}\nplaywright-core-sha256 {digest}\n"
    (root / "scripts").mkdir(exist_ok=True)
    (root / "scripts/playwright-pins.txt").write_text(pins)
