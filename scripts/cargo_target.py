"""Creates a cargo target dir the way cargo does, so `cargo clean` still accepts it.

A step that builds into a subfolder creates the parent without cargo's cache tag, and `cargo clean
--target-dir` refuses a dir without one.
"""

from __future__ import annotations

import sys
from pathlib import Path

CACHEDIR_TAG = (
    "Signature: 8a477f597d28d172789f06886806bc55\n"
    "# This file is a cache directory tag created by cargo.\n"
    "# For information about cache directory tags see https://bford.info/cachedir/\n"
)


def create_target_dir(target: Path) -> Path:
    target.mkdir(parents=True, exist_ok=True)
    tag = target / "CACHEDIR.TAG"
    if not tag.exists():
        tag.write_text(CACHEDIR_TAG, encoding="utf-8")
    return target


if __name__ == "__main__":
    create_target_dir(Path(sys.argv[1]))
