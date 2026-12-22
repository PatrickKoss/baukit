#!/usr/bin/env python3
"""Start the `backend` profile of a generated product with its defaults and delete an account.

It runs the images that the product's scripts/backend-image-smoke.sh built. The override below moves
only host ports and picks those images, so a default in compose.yaml that the API refuses fails here.
The test user of the realm then deletes its account, which the API does through the identity admin URL.
"""

from __future__ import annotations

import argparse
import json
import os
import signal
import tempfile
import time
import urllib.parse
import urllib.request
import uuid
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

    def url(self, service: str, port: int) -> str:
        output = self.run(
            "port", service, str(port), capture_output=True, text=True, check=True
        ).stdout
        return f"http://{output.strip()}"


def call(method: str, url: str, token: str = "", form: dict | None = None, body: dict | None = None):
    headers = {"Idempotency-Key": str(uuid.uuid4())}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    data = None
    if form is not None:
        data = urllib.parse.urlencode(form).encode()
    if body is not None:
        data = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    request = urllib.request.Request(url, data=data, headers=headers, method=method)
    with urllib.request.urlopen(request, timeout=REQUEST_TIMEOUT_SECONDS) as response:
        content = response.read()
        return json.loads(content) if content else None


def password_token(keycloak: str, realm: str, client: str, username: str, password: str) -> str:
    answer = call(
        "POST",
        f"{keycloak}/realms/{realm}/protocol/openid-connect/token",
        form={
            "grant_type": "password",
            "client_id": client,
            "username": username,
            "password": password,
            "scope": "openid",
        },
    )
    return answer["access_token"]


def delete_test_account(keycloak: str, api: str, realm: str) -> None:
    admin = password_token(keycloak, "master", "admin-cli", "admin", "admin")
    realm_url = f"{keycloak}/admin/realms/{realm}"
    web = f"{realm}-web"
    clients = call("GET", f"{realm_url}/clients?clientId={web}", admin)
    # The API needs a user token, and this throwaway realm may hand it out without a browser.
    client = {**clients[0], "directAccessGrantsEnabled": True}
    call("PUT", f"{realm_url}/clients/{client['id']}", admin, body=client)
    token = password_token(keycloak, realm, web, "test", "development-password")

    answer = call("DELETE", f"{api}/me", token)
    deadline = time.monotonic() + ERASURE_TIMEOUT_SECONDS
    while call("GET", f"{realm_url}/users?username=test&exact=true", admin):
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
            delete_test_account(
                stack.url("keycloak", KEYCLOAK_CONTAINER_PORT), stack.url("trace-net", api_port), realm
            )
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
