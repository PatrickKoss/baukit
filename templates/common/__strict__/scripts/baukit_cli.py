"""Build the baukit CLI of a checkout, run it and exit with its status.

`baukit_cli.py CHECKOUT TARGET_DIR ARGUMENT...`

Gates of several products share TARGET_DIR. Only the build of the CLI writes there: the CLI gets the
caller's environment, so the cargo commands it starts keep the caller's `CARGO_TARGET_DIR`, or use
the default of their own workspace when it is unset.

The lock covers the build and the start. Another gate can replace the binary only after the kernel
has loaded it, because `start_process` returns once the new process runs the binary.
"""

from __future__ import annotations

import fcntl
import json
import subprocess
import sys
from pathlib import Path

from process_runner import run_process, start_process

LOCK_NAME = "baukit-cli.lock"
SIGNAL_EXIT_BASE = 128


def build(checkout: str, target_dir: Path) -> str:
    """Build the CLI and return the path cargo reports for it, which a target triple moves."""
    command = ["cargo", "build", "--quiet", "--locked", "--bin", "baukit"]
    command += ["--manifest-path", f"{checkout}/cli/Cargo.toml", "--target-dir", str(target_dir)]
    command += ["--message-format", "json-render-diagnostics"]
    result = run_process(command, stdout=subprocess.PIPE, text=True)
    if result.returncode:
        raise SystemExit(result.returncode)
    messages = [json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
    binaries = [message["executable"] for message in messages if message.get("executable")]
    if not binaries:
        raise SystemExit(f"cargo built no baukit binary from {checkout}/cli")
    return binaries[-1]


def main() -> None:
    checkout, target, *arguments = sys.argv[1:]
    target_dir = Path(target).absolute()
    target_dir.mkdir(parents=True, exist_ok=True)
    with (target_dir / LOCK_NAME).open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        cli = start_process([build(checkout, target_dir), *arguments])
    status = cli.wait()
    raise SystemExit(status if status >= 0 else SIGNAL_EXIT_BASE - status)


if __name__ == "__main__":
    main()
