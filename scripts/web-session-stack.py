#!/usr/bin/env python3
"""Run a generated web client's `e2e/stack` specs against Keycloak and its API."""

from __future__ import annotations

import argparse
import http.client
import json
import os
import signal
import subprocess
import tempfile
import time
from http import HTTPStatus
from pathlib import Path

from fixture_ports import FixturePorts, fixture_ports
from process_runner import run_process, start_process

PLAYWRIGHT_IMAGE = "mcr.microsoft.com/playwright:v1.63.0-noble"
READY_TIMEOUT_SECONDS = 120
STOP_TIMEOUT_SECONDS = 30
WEB_PORT = 5173
STACK_CPUS = 2


def get_status(port: int, path: str) -> int:
    connection = http.client.HTTPConnection("localhost", port, timeout=2)
    try:
        connection.request("GET", path)
        return connection.getresponse().status
    finally:
        connection.close()


def wait_ready(port: int, path: str, process: subprocess.Popen) -> None:
    deadline = time.monotonic() + READY_TIMEOUT_SECONDS
    last_error = "readiness returned a non-200 status"
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"{process.args[0]} exited with {process.returncode}")
        try:
            if get_status(port, path) == HTTPStatus.OK:
                return
        except (OSError, http.client.HTTPException) as error:
            last_error = str(error)
        time.sleep(0.2)
    raise RuntimeError(f"localhost:{port}{path} did not become ready: {last_error}")


def stop(process: subprocess.Popen) -> None:
    process.terminate()
    try:
        process.wait(timeout=STOP_TIMEOUT_SECONDS)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def env_prefix(fixture: Path) -> str:
    return fixture.name.upper().replace("-", "_")


def deletes_identities(fixture: Path) -> bool:
    """Whether the stack's Keycloak is the fixture's identity admin API.

    Only the Keycloak flavor wires an identity admin URL into compose, and its default admin
    secret matches the bundled realm. Clerk and WorkOS fixtures delete through their hosted API,
    which refuses the placeholder secret.
    """
    compose = (fixture / "compose.yaml").read_text()
    return f"{env_prefix(fixture)}__AUTH__IDENTITY_ADMIN_BASE_URL" in compose


def erasure_state(fixture: Path) -> str:
    """The state the stack lets an erasure reach: a refused credential is retried for hours."""
    return "completed" if deletes_identities(fixture) else "pending"


def backend_environment(fixture: Path, ports: FixturePorts) -> dict[str, str]:
    prefix = env_prefix(fixture)
    environment = os.environ.copy()
    environment.update(
        {
            f"{prefix}__HTTP__PORT": str(ports.api),
            f"{prefix}__OPS__PORT": str(ports.ops),
            f"{prefix}__DATABASE__URL": (
                f"postgres://app:app@postgres:5432/{fixture.name.replace('-', '_')}"
            ),
            f"{prefix}__RATE_LIMIT__REDIS_URL": "redis://redis:6379/",
        }
    )
    if not deletes_identities(fixture):
        # Clerk and WorkOS fixtures need any admin secret to start; sign-in never uses it.
        environment[f"{prefix}__AUTH__IDENTITY_ADMIN_CLIENT_SECRET"] = "stack-test-placeholder"
    return environment


def binary_directory(fixture: Path) -> Path:
    target = os.environ.get("CARGO_TARGET_DIR") or fixture / "backend/target"
    return Path(target).resolve() / "debug"


def run_inside(fixture: Path, binaries: Path, ports: FixturePorts) -> None:
    environment = backend_environment(fixture, ports)
    web = fixture / "web"
    with tempfile.TemporaryFile(mode="w+") as output:
        started: list[subprocess.Popen] = []
        try:
            run_process(
                [str(binaries / "migrate")],
                cwd=fixture,
                env=environment,
                check=True,
            )
            api = start_process(
                [str(binaries / "api")],
                cwd=fixture,
                env=environment,
                stdout=output,
                stderr=subprocess.STDOUT,
            )
            started.append(api)
            wait_ready(ports.ops, "/readyz", api)
            vite = start_process(
                ["node", "node_modules/vite/bin/vite.js", "--port", str(WEB_PORT), "--strictPort"],
                cwd=web,
                stdout=output,
                stderr=subprocess.STDOUT,
            )
            started.append(vite)
            wait_ready(WEB_PORT, "/", vite)
            run_process(
                [
                    "node",
                    "node_modules/@playwright/test/cli.js",
                    "test",
                    "--config",
                    "e2e/playwright.stack.config.ts",
                    "--workers",
                    str(STACK_CPUS),
                ],
                cwd=web,
                env={
                    **os.environ,
                    "E2E_WEB_PORT": str(WEB_PORT),
                    "E2E_ERASURE_STATE": erasure_state(fixture),
                },
                check=True,
            )
        except BaseException:
            output.seek(0)
            print(output.read(), flush=True)
            raise
        finally:
            for process in reversed(started):
                stop(process)


def compose_override(repository: Path, fixture: Path, binaries: Path, keycloak_port: int) -> str:
    mounts = [
        f"{repository}:{repository}:ro",
        f"{fixture}:{fixture}",
        f"{binaries}:{binaries}:ro",
    ]
    return f"""services:
  postgres:
    ports: !reset []
  redis:
    ports: !reset []
  keycloak:
    ports: !reset []
    network_mode: service:stack
    depends_on:
      stack:
        condition: service_started
    environment:
      KC_HTTP_PORT: \"{keycloak_port}\"
      JAVA_OPTS_KC_HEAP: \"-Xms128m -Xmx512m\"
      JAVA_OPTS_APPEND: \"-XX:ActiveProcessorCount=2\"
    cpus: 2
    mem_limit: 1g
  stack:
    image: {PLAYWRIGHT_IMAGE}
    command: [sleep, infinity]
    user: \"{os.getuid()}:{os.getgid()}\"
    working_dir: {json.dumps(str(fixture))}
    environment:
      CI: \"true\"
      HOME: /tmp
      PYTHONDONTWRITEBYTECODE: \"1\"
    volumes: {json.dumps(mounts)}
    cpus: {STACK_CPUS}
    mem_limit: 2g
    shm_size: 1g
"""


def run(fixture: Path, repository: Path) -> None:
    binaries = binary_directory(fixture)
    ports = fixture_ports(fixture)
    if ports.keycloak is None:
        raise SystemExit(f"{fixture} has no Keycloak service")
    project = f"baukit-web-session-{os.getpid()}"
    with tempfile.TemporaryDirectory(prefix="baukit-web-session-") as temporary:
        override = Path(temporary) / "compose.yaml"
        override.write_text(compose_override(repository, fixture, binaries, ports.keycloak))
        compose = [
            "docker",
            "compose",
            "--project-name",
            project,
            "--file",
            str(fixture / "compose.yaml"),
            "--file",
            str(override),
        ]
        try:
            run_process(
                [*compose, "up", "--detach", "--wait", "postgres", "keycloak", "redis"], check=True
            )
            run_process(
                [
                    *compose,
                    "exec",
                    "--no-TTY",
                    "stack",
                    "python3",
                    str(Path(__file__).resolve()),
                    str(fixture),
                    "--inside",
                    str(binaries),
                    "--ports",
                    f"{ports.api},{ports.ops},{ports.keycloak}",
                ],
                check=True,
            )
        finally:
            run_process([*compose, "down", "--volumes"], check=True)


def stop_on_signal(signum: int, _frame) -> None:
    raise SystemExit(128 + signum)


def main() -> None:
    signal.signal(signal.SIGTERM, stop_on_signal)
    parser = argparse.ArgumentParser()
    parser.add_argument("fixture", type=Path)
    parser.add_argument("--inside", type=Path, metavar="BINARIES")
    parser.add_argument("--ports", metavar="API,OPS,KEYCLOAK")
    args = parser.parse_args()
    fixture = args.fixture.resolve()
    if args.inside is not None:
        api, ops, keycloak = (int(port) for port in args.ports.split(","))
        run_inside(fixture, args.inside, FixturePorts(api, ops, keycloak))
    else:
        run(fixture, Path(__file__).resolve().parents[1])


if __name__ == "__main__":
    main()
