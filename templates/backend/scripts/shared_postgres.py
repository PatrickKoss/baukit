"""The PostgreSQL server the tests of a mutation run share."""

from __future__ import annotations

import contextlib
import json
import select
import shutil
import subprocess
import time
from pathlib import Path
from threading import Lock

from process_runner import run_process, start_process

URL_VARIABLE = "BAUKIT_TEST_POSTGRES_SERVER_URL"
TEST_LABEL = "label=dev.baukit.test=true"
MANIFEST_LABEL = "dev.baukit.test.manifest-dir"
STOP_SECONDS = 30


class SharedPostgres:
    """Starts the server when the first test run asks for its URL.

    `holder` is a command that prints the URL and removes the server when its stdin closes, which
    also happens when this process is killed.
    """

    def __init__(self, holder: list[str], cwd: Path) -> None:
        self.command = holder
        self.cwd = cwd
        self.holder: subprocess.Popen | None = None
        self.address: str | None = None
        self.lock = Lock()

    def __enter__(self) -> SharedPostgres:
        return self

    def __exit__(self, *_: object) -> None:
        if self.holder is None:
            return
        with contextlib.suppress(OSError):
            self.holder.stdin.close()
        self.holder.terminate()
        with contextlib.suppress(subprocess.TimeoutExpired):
            self.holder.wait(STOP_SECONDS)
        self.holder.stdout.close()

    def url(self, deadline: float | None) -> str | None:
        """The server's superuser URL, or None when it is not ready at the deadline."""
        with self.lock:
            if self.address is None:
                self.address = self.start(deadline)
            return self.address

    def start(self, deadline: float | None) -> str | None:
        # Its own session: a signal to this process group must not stop the removal.
        self.holder = start_process(
            self.command,
            cwd=self.cwd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        timeout = None if deadline is None else max(0.0, deadline - time.monotonic())
        if not select.select([self.holder.stdout], [], [], timeout)[0]:
            return None
        address = self.holder.stdout.readline().strip()
        if not address:
            raise SystemExit("mutants: the shared PostgreSQL server did not start")
        return address


def remove_leftover_containers(directory: Path) -> None:
    """Remove the containers of tests that ran in `directory` and were killed before cleanup."""
    if shutil.which("docker") is None:
        return
    listing = run_process(
        ["docker", "ps", "--all", "--quiet", "--filter", TEST_LABEL],
        capture_output=True,
        text=True,
    )
    identities = listing.stdout.split()
    if not identities:
        return
    found = run_process(["docker", "inspect", *identities], capture_output=True, text=True)
    for container in json.loads(found.stdout or "[]"):
        manifest = container["Config"]["Labels"].get(MANIFEST_LABEL)
        if manifest and Path(manifest).is_relative_to(directory):
            command = ["docker", "rm", "--force", "--volumes", container["Id"]]
            run_process(command, capture_output=True)
