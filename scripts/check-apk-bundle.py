#!/usr/bin/env python3
"""Fail when a changed file in node_modules does not reach the release APK of a generated app.

Builds the APK twice with the app's own build-android.sh. Before each build it writes a new text
into an installed package that the app loads, then it looks for that text in the bundle of the APK.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import re
import secrets
import sys
import time
import zipfile
from pathlib import Path

from process_runner import run_process

INSTALLED_FILE = Path("node_modules/@baukit/telemetry-native/dist/index.js")
APK = Path("android/app/build/outputs/apk/release/app-release.apk")
BUNDLE = "assets/index.android.bundle"
MARKER = re.compile(rb"baukit-bundle-proof-[a-z]+-[0-9a-f]{16}")


def replace_file(path: Path, content: bytes) -> None:
    """Gives `path` a new inode, because pnpm hard-links it to the package it was installed from."""
    temporary = path.with_name(f"{path.name}.bundle-proof")
    temporary.write_bytes(content)
    os.replace(temporary, path)


def build(mobile: Path) -> None:
    """Builds inside a gate step, where build-android.sh does not install the packages again."""
    environment = {
        **os.environ,
        "BAUKIT_GATE_STEP": "apk-bundle",
        "BAUKIT_QA_APK_VARIANT": "release",
    }
    run_process(["bash", "scripts/qa/build-android.sh"], cwd=mobile, env=environment, check=True)


def bundle_problem(apk: Path, marker: str, installed: Path) -> str | None:
    with zipfile.ZipFile(apk) as archive:
        bundle = archive.read(BUNDLE)
    found = sorted({match.decode() for match in MARKER.findall(bundle)})
    if found == [marker]:
        return None
    return (
        f"{apk} does not hold the JavaScript of its build\n"
        f"  {installed} says: {marker}\n"
        f"  {BUNDLE} says: {', '.join(found) or 'no marker at all'}\n"
        f"  {BUNDLE}: {len(bundle)} bytes, sha256 {hashlib.sha256(bundle).hexdigest()}"
    )


def check(mobile: Path) -> str | None:
    installed = (mobile / INSTALLED_FILE).resolve(strict=True)
    original = installed.read_bytes()
    try:
        for name in ("first", "second"):
            marker = f"baukit-bundle-proof-{name}-{secrets.token_hex(8)}"
            replace_file(installed, original + f"\nglobalThis.bundleProof = '{marker}';\n".encode())
            started = time.monotonic()
            build(mobile)
            print(f"apk bundle: the {name} release build took {time.monotonic() - started:.0f} s")
            problem = bundle_problem(mobile / APK, marker, installed)
            if problem is not None:
                return f"{name} build: {problem}"
    finally:
        replace_file(installed, original)
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mobile", type=Path, help="the mobile folder of a generated product")
    problem = check(parser.parse_args().mobile.resolve())
    if problem is not None:
        print(f"apk bundle: {problem}", file=sys.stderr)
        return 1
    print(f"apk bundle: a changed {INSTALLED_FILE} reached the release APK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
