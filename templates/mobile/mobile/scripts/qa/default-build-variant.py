"""Print the default variant of Android and iOS QA builds, release or debug, for a package.json.

A debug build with expo-dev-client opens its launcher and waits for Metro, so an app that has the
package tests the release build.
"""

import json
import sys
from pathlib import Path


def default_variant(package_json: Path) -> str:
    manifest = json.loads(package_json.read_text()) if package_json.is_file() else {}
    fields = ("dependencies", "devDependencies")
    has_dev_client = any("expo-dev-client" in manifest.get(field, {}) for field in fields)
    return "release" if has_dev_client else "debug"


if __name__ == "__main__":
    print(default_variant(Path(sys.argv[1])))
