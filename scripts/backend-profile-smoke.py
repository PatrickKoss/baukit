#!/usr/bin/env python3
"""Start the `backend` profile of a generated product with its defaults and delete an account.

It runs the images that the product's scripts/backend-image-smoke.sh built. The override below
moves only host ports and picks those images, so a default in compose.yaml that the API refuses
fails here. The test user of the realm then deletes its account, which the API does through the
identity admin URL. Last, a second forwarder in `trace-net` serves an upstream that resets every
connection, and each client must see its connection end.

A stop signal ends the run after it removed the stack. The containers carry the labels that
reap-test-containers.sh reads, for a run that was killed.
"""

from __future__ import annotations

import argparse
import contextlib
import http.client
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import urllib.parse
import uuid
from http import HTTPStatus
from pathlib import Path

from fixture_ports import KEYCLOAK_CONTAINER_PORT, compose_config, listening_ports
from process_runner import run_process
from stop_signals import STOP_SIGNALS, end_on_stop_signals, run_to_its_end

READY_TIMEOUT_SECONDS = 300
ERASURE_TIMEOUT_SECONDS = 30
REQUEST_TIMEOUT_SECONDS = 15
RESET_TIMEOUT_SECONDS = 60
# stop_fixture_branches sends KILL after 10 s.
STOP_TIMEOUT_SECONDS = 1
REMOVE_ATTEMPTS = 3
STACK_SERVICES = ("postgres", "redis", "keycloak", "trace-net", "backend-migrate", "backend")
UPSTREAM_RESET = Path(__file__).with_name("UpstreamReset.java")
RESET_COMMAND = """
mkdir /tmp/reset
cat >/tmp/reset/UpstreamReset.java
sed -e 's/new ServerSocket([0-9]*,/new ServerSocket(18081,/' \\
    -e 's/"keycloak", 8080/"127.0.0.1", 18080/' \\
    /tmp/ForwardToKeycloak.java >/tmp/reset/ForwardToKeycloak.java
java -Xmx64m /tmp/reset/ForwardToKeycloak.java &
trap 'kill "$!"' EXIT
java -Xmx64m /tmp/reset/UpstreamReset.java 18081 18080 "$!"
"""


def image_id(tag: str) -> str:
    return run_process(
        ["docker", "image", "inspect", "--format", "{{.Id}}", tag],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()


def cleanup_labels() -> dict[str, str]:
    return {
        "dev.baukit.test": "true",
        "dev.baukit.test.pid": str(os.getpid()),
        "dev.baukit.test.started-at": str(int(time.time())),
        "dev.baukit.test.binary": Path("/proc/self/exe").readlink().name,
        "dev.baukit.test.pid-ns": str(Path("/proc/self/ns/pid").readlink()),
        "dev.baukit.test.host": os.uname().nodename,
    }


def override_yaml(images: dict[str, str], api_port: int) -> str:
    settings = {
        "postgres": "    ports: !reset []\n",
        "redis": "    ports: !reset []\n",
        "keycloak": f"    ports: !override\n      - 127.0.0.1::{KEYCLOAK_CONTAINER_PORT}\n",
        "trace-net": f"    ports: !override\n      - 127.0.0.1::{api_port}\n",
    }
    for service, image in images.items():
        settings[service] = f"    build: !reset null\n    image: {image}\n    pull_policy: never\n"
    labels = json.dumps(cleanup_labels())
    return "services:\n" + "".join(
        f"  {service}:\n    labels: {labels}\n{settings[service]}" for service in STACK_SERVICES
    )


class Stack:
    def __init__(self, fixture: Path, override: Path) -> None:
        self.command = [
            "docker",
            "compose",
            "--project-name",
            f"baukit-backend-profile-{os.getpid()}",
            "--file",
            str(fixture / "compose.yaml"),
            "--file",
            str(override),
            "--profile",
            "backend",
        ]

    def run(self, *arguments: str, **options):
        return run_process([*self.command, *arguments], **options)

    def remove(self) -> str:
        """Removes the stack and returns why it is still there, or an empty string.

        It keeps the output of docker compose, because the reader of the caller's may be gone.
        """
        down = [*self.command, "down", "--volumes", "--remove-orphans"]
        output = ""
        for _ in range(REMOVE_ATTEMPTS):
            removed = run_to_its_end(
                [*down, "--timeout", str(STOP_TIMEOUT_SECONDS)],
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
            )
            if not removed.returncode:
                return ""
            output = removed.stdout
        return f"the backend profile stack is still there: {output}"

    def address(self, service: str, port: int) -> str:
        output = self.run(
            "port", service, str(port), capture_output=True, text=True, check=True
        ).stdout
        return output.strip()


def call(method: str, address: str, path: str, headers: dict[str, str], data: str | None = None):
    connection = http.client.HTTPConnection(address, timeout=REQUEST_TIMEOUT_SECONDS)
    try:
        connection.request(method, path, data, headers)
        response = connection.getresponse()
        content = response.read().decode()
    finally:
        connection.close()
    if response.status >= HTTPStatus.BAD_REQUEST:
        raise RuntimeError(f"{method} {path} answered {response.status}: {content}")
    return json.loads(content) if content else None


def bearer(keycloak: str, realm: str, client: str, login: tuple[str, str]) -> dict[str, str]:
    username, password = login
    form = {
        "grant_type": "password",
        "client_id": client,
        "username": username,
        "password": password,
        "scope": "openid",
    }
    answer = call(
        "POST",
        keycloak,
        f"/realms/{realm}/protocol/openid-connect/token",
        {"Content-Type": "application/x-www-form-urlencoded"},
        urllib.parse.urlencode(form),
    )
    return {"Authorization": f"Bearer {answer['access_token']}"}


def delete_test_account(keycloak: str, api: str, realm: str) -> None:
    admin = bearer(keycloak, "master", "admin-cli", ("admin", "admin"))
    realm_path = f"/admin/realms/{realm}"
    web = f"{realm}-web"
    client = call("GET", keycloak, f"{realm_path}/clients?clientId={web}", admin)[0]
    # The API needs a user token, and this throwaway realm may hand it out without a browser.
    client["directAccessGrantsEnabled"] = True
    call(
        "PUT",
        keycloak,
        f"{realm_path}/clients/{client['id']}",
        {**admin, "Content-Type": "application/json"},
        json.dumps(client),
    )
    user = bearer(keycloak, realm, web, ("test", "development-password"))

    answer = call("DELETE", api, "/me", {**user, "Idempotency-Key": str(uuid.uuid4())})
    deadline = time.monotonic() + ERASURE_TIMEOUT_SECONDS
    while call("GET", keycloak, f"{realm_path}/users?username=test&exact=true", admin):
        if time.monotonic() > deadline:
            raise RuntimeError(f"Keycloak still has the deleted account; DELETE /me said {answer}")
        time.sleep(1)


def check_upstream_reset(stack: Stack) -> None:
    stack.run(
        "exec",
        "--no-TTY",
        "trace-net",
        "sh",
        "-ec",
        RESET_COMMAND,
        input=UPSTREAM_RESET.read_text(),
        text=True,
        timeout=RESET_TIMEOUT_SECONDS,
        check=True,
    )


def check_stack(stack: Stack, api_port: int, realm: str) -> None:
    started = stack.run(
        "up", "--detach", "--wait", "--wait-timeout", str(READY_TIMEOUT_SECONDS), "backend"
    )
    if started.returncode:
        stack.run("logs", "--tail", "50", "backend", "backend-migrate", "trace-net")
        raise SystemExit("the backend profile does not start with its defaults")
    keycloak = stack.address("keycloak", KEYCLOAK_CONTAINER_PORT)
    delete_test_account(keycloak, stack.address("trace-net", api_port), realm)
    check_upstream_reset(stack)


def ignore_stop_signals() -> None:
    for signum in STOP_SIGNALS:
        signal.signal(signum, signal.SIG_IGN)


def check_and_remove(stack: Stack, api_port: int, realm: str) -> None:
    """Checks the stack and removes it on every way out. The first failure is the one it raises.

    The inner `finally` may still raise for a stop signal, so the removal is outside of it.
    """
    try:
        try:
            check_stack(stack, api_port, realm)
        finally:
            ignore_stop_signals()
    except BaseException:
        if left := stack.remove():
            with contextlib.suppress(OSError):
                print(left, file=sys.stderr, flush=True)
        raise
    if left := stack.remove():
        raise SystemExit(left)


def smoke(fixture: Path) -> None:
    realm = json.loads((fixture / "keycloak/realm.json").read_text())["realm"]
    images = {
        "backend": image_id(f"{fixture.name}-api:image-smoke"),
        "backend-migrate": image_id(f"{fixture.name}-migrate:image-smoke"),
    }
    api_port, _ = listening_ports(compose_config(fixture))
    with tempfile.TemporaryDirectory(prefix="baukit-backend-profile-") as temporary:
        override = Path(temporary) / "compose.yaml"
        override.write_text(override_yaml(images, api_port))
        check_and_remove(Stack(fixture, override), api_port, realm)
    print("backend profile: the api starts with its defaults and deletes an account", flush=True)


def main() -> None:
    end_on_stop_signals()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path)
    smoke(parser.parse_args().fixture.resolve())


if __name__ == "__main__":
    main()
