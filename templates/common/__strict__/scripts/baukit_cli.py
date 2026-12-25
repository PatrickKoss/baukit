"""Build the baukit CLI of a checkout and print the path of its binary.

`baukit_cli.py CHECKOUT TARGET_DIR LOCK_FILE`, with LOCK_FILE open on file descriptor 9.

Gates of several products share TARGET_DIR. The script locks that descriptor and leaves it locked,
so the caller, which shares it, keeps the lock until it closes the descriptor to start the binary.
Until then no other gate can replace the binary.

The build uses no compiler wrapper, whatever the caller has. One wrapper leaves files in TARGET_DIR
that a build with another wrapper or none cannot overwrite. An empty variable also turns a wrapper
from the cargo configuration of the user off.
"""

from __future__ import annotations

import fcntl
import json
import os
import subprocess
import sys

from process_runner import run_process

LOCK_DESCRIPTOR = 9
NO_WRAPPER = dict.fromkeys(
    (
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_RUSTC_WRAPPER",
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    ),
    "",
)


def lock(lock_file: str) -> None:
    try:
        fcntl.flock(LOCK_DESCRIPTOR, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        print(
            f"waiting for {lock_file}: another gate builds the baukit CLI",
            file=sys.stderr,
            flush=True,
        )
        fcntl.flock(LOCK_DESCRIPTOR, fcntl.LOCK_EX)


def build(checkout: str, target_dir: str) -> str:
    """Build the CLI and return the path cargo reports for it, which a target triple moves."""
    command = ["cargo", "build", "--quiet", "--locked", "--bin", "baukit"]
    command += ["--manifest-path", f"{checkout}/cli/Cargo.toml", "--target-dir", target_dir]
    command += ["--message-format", "json-render-diagnostics"]
    result = run_process(
        command, stdout=subprocess.PIPE, text=True, env={**os.environ, **NO_WRAPPER}
    )
    if result.returncode:
        raise SystemExit(result.returncode)
    messages = [json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
    binaries = [message["executable"] for message in messages if message.get("executable")]
    if not binaries:
        raise SystemExit(f"cargo built no baukit binary from {checkout}/cli")
    return binaries[-1]


def main() -> None:
    checkout, target_dir, lock_file = sys.argv[1:]
    lock(lock_file)
    print(build(checkout, target_dir))


if __name__ == "__main__":
    main()
