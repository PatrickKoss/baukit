#!/usr/bin/env python3
"""Start the `backend` profile of a generated product with its defaults and delete an account.

It runs the images that the product's scripts/backend-image-smoke.sh built. The override below
moves only host ports and picks those images, so a default in compose.yaml that the API refuses
fails here. The test user of the realm then deletes its account, which the API does through the
identity admin URL.
"""

from __future__ import annotations

import argparse
import http.client
import json
import os
import signal
import tempfile
import time
import urllib.parse
import uuid
from http import HTTPStatus
from pathlib import Path

from fixture_ports import KEYCLOAK_CONTAINER_PORT, fixture_ports
from process_runner import run_process

READY_TIMEOUT_SECONDS = 300
ERASURE_TIMEOUT_SECONDS = 30
REQUEST_TIMEOUT_SECONDS = 15


def image_id(tag: str) -> str:
    return run_process(
        ["docker", "image", "inspect", "--format", "{{.Id}}", tag],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()


def override_yaml(images: dict[str, str], api_port: int) -> str:
    services = "".join(
        f"  {service}:\n    build: !reset null\n    image: {image}\n    pull_policy: never\n"
        for service, image in images.items()
    )
    return f"""services:
{services}  postgres:
    ports: !reset []
  redis:
    ports: !reset []
  keycloak:
    ports: !override
      - 127.0.0.1::{KEYCLOAK_CONTAINER_PORT}
  trace-net:
    ports: !override
      - 127.0.0.1::{api_port}
"""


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


def smoke(fixture: Path) -> None:
    realm = json.loads((fixture / "keycloak/realm.json").read_text())["realm"]
    images = {
        "backend": image_id(f"{fixture.name}-api:image-smoke"),
        "backend-migrate": image_id(f"{fixture.name}-migrate:image-smoke"),
    }
    api_port = fixture_ports(fixture).api
    with tempfile.TemporaryDirectory(prefix="baukit-backend-profile-") as temporary:
        override = Path(temporary) / "compose.yaml"
        override.write_text(override_yaml(images, api_port))
        stack = Stack(fixture, override)
        try:
            started = stack.run(
                "up",
                "--detach",
                "--wait",
                "--wait-timeout",
                str(READY_TIMEOUT_SECONDS),
                "backend",
            )
            if started.returncode:
                stack.run("logs", "--tail", "50", "backend", "backend-migrate", "trace-net")
                raise SystemExit("the backend profile does not start with its defaults")
            keycloak = stack.address("keycloak", KEYCLOAK_CONTAINER_PORT)
            delete_test_account(keycloak, stack.address("trace-net", api_port), realm)
        finally:
            stack.run("down", "--volumes", "--remove-orphans", check=True)
    print("backend profile: the api starts with its defaults and deletes an account", flush=True)


def stop_on_signal(signum: int, _frame) -> None:
    raise SystemExit(128 + signum)


def main() -> None:
    signal.signal(signal.SIGTERM, stop_on_signal)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path)
    smoke(parser.parse_args().fixture.resolve())


if __name__ == "__main__":
    main()
