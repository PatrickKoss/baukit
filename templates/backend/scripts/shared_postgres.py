"""The servers the tests of a mutation run share, and the removal of what killed tests leave."""

from __future__ import annotations

import contextlib
import json
import os
import select
import shutil
import subprocess
import time
from datetime import datetime
from pathlib import Path
from threading import Lock
from urllib.parse import urlsplit

from process_runner import run_process, start_process

URL_VARIABLE = "BAUKIT_TEST_POSTGRES_SERVER_URL"
TEST_LABEL = "label=dev.baukit.test=true"
MANIFEST_LABEL = "dev.baukit.test.manifest-dir"
DOCKER_NETWORKS = {"bridge", "host", "none"}
POSTGRES_PORT = 5432
DROP_UNUSED_DATABASES = """
SELECT format('DROP DATABASE %I', datname) FROM pg_database AS test
WHERE starts_with(datname, 'baukit_test_') AND NOT EXISTS (
  SELECT FROM pg_stat_activity
  WHERE datid = test.oid AND backend_type = 'client backend'
) \\gexec
"""
STOP_SECONDS = 30
READ_BYTES = 4096


class SharedServer:
    """Starts a holder command on first use and stops it on exit.

    The holder prints what the tests need and removes its server when its stdin closes, which also
    happens when this process is killed. The exit sends SIGTERM first, because a signal after the
    end of stdin can interrupt the removal.
    """

    def __init__(self, holder: list[str], cwd: Path, name: str) -> None:
        self.command = holder
        self.cwd = cwd
        self.name = name
        self.holder: subprocess.Popen | None = None
        self.unread = b""
        self.lock = Lock()

    def __enter__(self) -> SharedServer:
        return self

    def __exit__(self, *_: object) -> None:
        if self.holder is None:
            return
        self.holder.terminate()
        with contextlib.suppress(OSError):
            self.holder.stdin.close()
        with contextlib.suppress(subprocess.TimeoutExpired):
            self.holder.wait(STOP_SECONDS)
        self.holder.stdout.close()

    def start(self) -> None:
        # Its own session: a signal to this process group must not stop the removal.
        self.holder = start_process(
            self.command,
            cwd=self.cwd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            start_new_session=True,
        )

    def line(self, deadline: float | None) -> str | None:
        """The holder's next output line without its newline, or None at the deadline."""
        while b"\n" not in self.unread:
            timeout = None if deadline is None else max(0.0, deadline - time.monotonic())
            if not select.select([self.holder.stdout], [], [], timeout)[0]:
                return None
            chunk = os.read(self.holder.stdout.fileno(), READ_BYTES)
            if not chunk:
                raise SystemExit(f"mutants: the shared {self.name} did not start")
            self.unread += chunk
        line, _, self.unread = self.unread.partition(b"\n")
        return line.decode()


class SharedPostgres(SharedServer):
    """The PostgreSQL server; its holder prints the superuser URL."""

    def __init__(self, holder: list[str], cwd: Path) -> None:
        super().__init__(holder, cwd, "PostgreSQL server")
        self.address: str | None = None

    def url(self, deadline: float | None) -> str | None:
        """The server's superuser URL, or None when it is not ready at the deadline."""
        with self.lock:
            if self.address is None:
                self.start()
                self.address = self.line(deadline)
                if self.address == "":
                    raise SystemExit("mutants: the shared PostgreSQL server did not start")
            return self.address


class SharedFixture(SharedServer):
    """A product fixture; its holder prints `NAME=VALUE` lines and then an empty line."""

    def __init__(self, holder: list[str], cwd: Path, name: str) -> None:
        super().__init__(holder, cwd, f"fixture {name}")
        self.variables: dict[str, str] | None = None

    def environment(self, deadline: float | None) -> dict[str, str] | None:
        """The variables the tests get, or None when the fixture is not ready at the deadline."""
        with self.lock:
            if self.variables is None:
                self.start()
                self.variables = self.read(deadline)
            return self.variables

    def read(self, deadline: float | None) -> dict[str, str] | None:
        variables = {}
        while line := self.line(deadline):
            name, separator, value = line.partition("=")
            if not separator:
                raise SystemExit(f"mutants: {self.name} printed {line!r}, not NAME=VALUE")
            variables[name] = value
        return None if line is None else variables


def remove_leftover_containers(directory: Path, networks_since: float | None = None) -> None:
    """Remove the containers of tests that ran in `directory` and were killed before cleanup.

    With `networks_since`, an epoch time, the networks those containers used go too when they were
    created after it and no other container uses them.
    """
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
    networks = set()
    for container in json.loads(found.stdout or "[]"):
        manifest = container["Config"]["Labels"].get(MANIFEST_LABEL)
        if manifest and Path(manifest).is_relative_to(directory):
            if networks_since is not None:
                networks |= set(container["NetworkSettings"]["Networks"] or {})
            command = ["docker", "rm", "--force", "--volumes", container["Id"]]
            run_process(command, capture_output=True)
    if networks_since is not None:
        remove_networks(networks - DOCKER_NETWORKS, networks_since)


def drop_leftover_databases(server_url: str) -> None:
    """Drop the databases that killed tests left on the shared server with this superuser URL.

    baukit-test starts the name of each database it creates with `baukit_test_`. A database with a
    connection stays, also when the connection opens after the check: DROP DATABASE refuses it.
    """
    server = urlsplit(server_url)
    published = f":{server.port}->{POSTGRES_PORT}/tcp"
    listing = run_process(
        ["docker", "ps", "--filter", TEST_LABEL, "--format", "json"],
        capture_output=True,
        text=True,
    )
    for container in map(json.loads, listing.stdout.splitlines()):
        if published in container["Ports"]:
            client = ["psql", "--no-psqlrc", "--quiet", "--username", server.username]
            run_process(
                ["docker", "exec", "--interactive", container["ID"], *client],
                input=DROP_UNUSED_DATABASES,
                text=True,
            )


def remove_networks(names: set[str], since: float) -> None:
    if not names:
        return
    found = run_process(
        ["docker", "network", "inspect", *sorted(names)], capture_output=True, text=True
    )
    for network in json.loads(found.stdout or "[]"):
        created = datetime.fromisoformat(network["Created"]).timestamp()
        if created >= since and not network.get("Containers"):
            run_process(["docker", "network", "rm", network["Id"]], capture_output=True)
