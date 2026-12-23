#!/usr/bin/env python3
"""Run a generated backend against its compose services and an rmcp client."""

from __future__ import annotations

import argparse
import base64
import contextlib
import http.cookiejar
import importlib.util
import json
import os
import secrets
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from collections.abc import Iterator
from http import HTTPStatus
from pathlib import Path

from fixture_ports import FixturePorts, fixture_ports
from playwright_stack import DOCKER_RETRY, container_user, stack_image_yaml
from process_runner import end_now, run_process, running_process, wait_for_end
from stop_signals import end_on_stop_signals, run_to_its_end

STOP_TIMEOUT_SECONDS = 30


def wait_ready(url: str, process: subprocess.Popen) -> None:
    deadline = time.monotonic() + 60
    last_error = "readiness returned a non-200 status"
    while time.monotonic() < deadline:
        if wait_for_end(process, time.monotonic()) is not None:
            raise RuntimeError(f"backend exited with {process.returncode}")
        try:
            with urllib.request.urlopen(url, timeout=2) as response:
                if response.status == HTTPStatus.OK:
                    return
        except (urllib.error.URLError, TimeoutError) as error:
            last_error = str(error)
        time.sleep(0.2)
    raise RuntimeError(f"backend did not become ready: {last_error}")


def reconcile_scopes(fixture: Path, issuer: str, resource: str) -> None:
    scripts = fixture / "scripts"
    sys.path.insert(0, str(scripts))
    try:
        spec = importlib.util.spec_from_file_location(
            "mcp_reconcile", scripts / "reconcile_keycloak.py"
        )
        if spec is None or spec.loader is None:
            raise RuntimeError("cannot load generated realm reconciler")
        reconcile = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = reconcile
        spec.loader.exec_module(reconcile)
    finally:
        sys.path.pop(0)

    class RecordingApi(reconcile.KeycloakApi):
        def __init__(self, base_url: str):
            super().__init__(base_url)
            self.mutations: list[tuple[str, str]] = []

        def request(self, method, path, payload=None, query=None, form=None):
            if method != "GET":
                self.mutations.append((method, path))
            return super().request(method, path, payload, query, form)

    api = RecordingApi(issuer.split("/realms/", 1)[0])
    api.token = api.authenticate(
        os.environ.get("KEYCLOAK_ADMIN_USERNAME", "admin"),
        os.environ.get("KEYCLOAK_ADMIN_PASSWORD", "admin"),
    )
    desired = json.loads((fixture / "keycloak/realm.json").read_text())
    realm = desired["realm"]
    config = reconcile.load_reconcile_config(fixture / "keycloak/reconcile.json")
    audience_scope = next(
        scope for scope in desired["clientScopes"] if scope["name"] == "items:read"
    )
    audience_scope["protocolMappers"] = [
        {
            "name": "reconcile-audience",
            "protocol": "openid-connect",
            "protocolMapper": "oidc-audience-mapper",
            "config": {
                "included.custom.audience": resource,
                "access.token.claim": "true",
                "id.token.claim": "false",
            },
        }
    ]
    desired["clientScopes"].append(
        {
            "name": "reconcile:read",
            "protocol": "openid-connect",
            "attributes": {"include.in.token.scope": "true"},
        }
    )
    desired["defaultOptionalClientScopes"].append("reconcile:read")
    desired_client = next(
        client for client in desired["clients"] if client["clientId"] == f"{fixture.name}-mcp"
    )
    desired_client["optionalClientScopes"].append("reconcile:read")
    scope = api.find(realm, "client-scopes", "name", audience_scope["name"])[0]
    api.create_scope_mapper(realm, scope["id"], audience_scope["protocolMappers"][0])
    mapper = next(
        mapper
        for mapper in api.scope_mappers(realm, scope["id"])
        if mapper["protocolMapper"] == "oidc-audience-mapper"
    )
    wrong_mapper = {
        **mapper,
        "config": {
            **mapper["config"],
            "included.custom.audience": "https://wrong.example/mcp",
        },
    }
    api.update_scope_mapper(realm, scope["id"], mapper["id"], wrong_mapper)
    client = api.find(realm, "clients", "clientId", f"{fixture.name}-mcp")[0]
    basic = api.find(realm, "client-scopes", "name", "basic")[0]
    api.delete(realm, f"clients/{client['id']}/default-client-scopes", basic["id"])
    api.delete(realm, f"clients/{client['id']}/optional-client-scopes", scope["id"])
    api.delete(realm, "default-default-client-scopes", basic["id"])
    reconciler = reconcile.RealmReconciler(api)
    reconciler.reconcile(desired, config, set())
    updated = next(
        value for value in api.scope_mappers(realm, scope["id"]) if value["id"] == mapper["id"]
    )
    expected = next(
        value for value in audience_scope["protocolMappers"] if value["name"] == mapper["name"]
    )
    mismatched = [
        key for key, value in expected["config"].items() if updated["config"].get(key) != value
    ]
    if mismatched:
        raise RuntimeError("scope audience mapper was not repaired: " + ", ".join(mismatched))
    for collection, identity, name in [
        ("default-default-client-scopes", None, "basic"),
        ("default-client-scopes", client["id"], "basic"),
        ("optional-client-scopes", client["id"], "items:read"),
        ("default-optional-client-scopes", None, "reconcile:read"),
        ("optional-client-scopes", client["id"], "reconcile:read"),
    ]:
        names = {value["name"] for value in api.scope_bindings(realm, collection, identity)}
        if name not in names:
            raise RuntimeError(f"scope binding was not repaired in {collection}")
    api.mutations.clear()
    reconciler.reconcile(desired, config, set())
    if api.mutations:
        writes = ", ".join(f"{method} {path}" for method, path in api.mutations)
        raise RuntimeError("a second realm reconciliation changed Keycloak: " + writes)
    print(
        "Keycloak: repaired scopes, bindings and audience mappers; second reconciliation made "
        "no writes",
        flush=True,
    )


@contextlib.contextmanager
def ready_backend(
    fixture: Path, environment: dict[str, str], output, ops_port: int
) -> Iterator[None]:
    with running_process(
        [str(fixture / "backend/target/debug/api")],
        stop_backend,
        cwd=fixture,
        env=environment,
        stdout=output,
        stderr=subprocess.STDOUT,
    ) as backend:
        wait_ready(f"http://localhost:{ops_port}/readyz", backend)
        yield
        stop_backend(backend)


def stop_backend(backend: subprocess.Popen) -> None:
    backend.terminate()
    if wait_for_end(backend, time.monotonic() + STOP_TIMEOUT_SECONDS) is None:
        end_now(backend)


def load_pkce(fixture: Path):
    module_path = fixture / "scripts/pkce-login.py"
    spec = importlib.util.spec_from_file_location("mcp_pkce", module_path)
    if spec is None or spec.loader is None:
        raise RuntimeError("cannot load generated PKCE helper")
    pkce = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = pkce
    spec.loader.exec_module(pkce)
    return pkce


def pkce_login(pkce, issuer: str, redirect_uri: str, **login: str) -> str:
    opener = urllib.request.build_opener(
        urllib.request.HTTPCookieProcessor(
            http.cookiejar.CookieJar(policy=pkce.LocalDevelopmentCookiePolicy())
        ),
        pkce.CallbackRedirectHandler(redirect_uri),
    )
    request = pkce.LoginRequest(
        username="test",
        password="development-password",
        redirect_uri=redirect_uri,
        **login,
    )
    return pkce.login(opener, pkce.discover(opener, issuer), request)


def check_mcp_claims(token: str, issuer: str, resource: str) -> None:
    payload = token.split(".")[1]
    claims = json.loads(base64.urlsafe_b64decode(payload + "=" * (-len(payload) % 4)))
    audience = claims.get("aud", [])
    if isinstance(audience, str):
        audience = [audience]
    if claims.get("iss") != issuer or resource not in audience or not claims.get("sub"):
        raise RuntimeError("issued token lacks the expected issuer, resource audience, or subject")
    if "items:read" not in claims.get("scope", "").split():
        raise RuntimeError("issued token lacks items:read")


def create_item(api_url: str, web_token: str, item_name: str) -> None:
    request = urllib.request.Request(
        f"{api_url}/items",
        data=json.dumps({"name": item_name}).encode(),
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {web_token}",
        },
        method="POST",
    )
    with urllib.request.urlopen(request, timeout=5) as response:
        item = json.load(response)
        if response.status != HTTPStatus.CREATED or item["name"] != item_name:
            raise RuntimeError("REST did not create the smoke item")


def check_rest_rejects(api_url: str, web_token: str) -> None:
    denied = urllib.request.Request(
        f"{api_url}/me", headers={"Authorization": f"Bearer {web_token}"}
    )
    try:
        urllib.request.urlopen(denied, timeout=5).close()
    except urllib.error.HTTPError as error:
        if error.code != HTTPStatus.UNAUTHORIZED:
            raise
    else:
        raise RuntimeError("REST accepted a token from a client outside authorized_parties")


def check_resource_metadata(api_url: str, resource: str, issuer: str) -> None:
    with urllib.request.urlopen(
        f"{api_url}/.well-known/oauth-protected-resource", timeout=5
    ) as response:
        metadata = json.load(response)
    if metadata["resource"] != resource or metadata["authorization_servers"] != [issuer]:
        raise RuntimeError(f"incorrect resource metadata: {metadata}")
    print("metadata: " + json.dumps(metadata, sort_keys=True), flush=True)


def run_connect_example(repository: Path, resource: str, token: str, item_name: str) -> None:
    client_environment = os.environ.copy()
    client_environment.update(
        {
            "MCP_RESOURCE_URL": resource,
            "MCP_ACCESS_TOKEN": token,
            "MCP_EXPECT_ITEM_NAME": item_name,
        }
    )
    run_process(
        [str(repository / "rust/target/debug/examples/connect")],
        env=client_environment,
        check=True,
    )


def database_url(name: str, login: str) -> str:
    return f"postgres://{login}:app@postgres:5432/{name.replace('-', '_')}"


def backend_environment(
    name: str, prefix: str, internal_jwks: str, ports: FixturePorts
) -> dict[str, str]:
    environment = os.environ.copy()
    environment[f"{prefix}__HTTP__PORT"] = str(ports.api)
    environment[f"{prefix}__OPS__PORT"] = str(ports.ops)
    environment[f"{prefix}__DATABASE__URL"] = database_url(name, f"{name.replace('-', '_')}_app")
    environment[f"{prefix}__RATE_LIMIT__REDIS_URL"] = "redis://redis:6379/"
    environment[f"{prefix}__AUTH__JWKS_URI"] = internal_jwks
    environment[f"{prefix}__AUTH__AUTHORIZED_PARTIES"] = json.dumps([f"{name}-web"])
    return environment


def mcp_environment(
    prefix: str, issuer: str, internal_jwks: str, resource: str, api_port: int
) -> dict[str, str]:
    return {
        f"{prefix}__MCP__ENABLED": "true",
        f"{prefix}__MCP__JWKS_URI": internal_jwks,
        f"{prefix}__MCP__RESOURCE_URL": resource,
        f"{prefix}__MCP__ISSUER": issuer,
        f"{prefix}__MCP__ALLOWED_HOSTS": json.dumps([f"localhost:{api_port}"]),
        f"{prefix}__MCP__ALLOWED_ORIGINS": "[]",
    }


def run_backend(
    fixture: Path, repository: Path, ports: FixturePorts, service: str = "smoke"
) -> None:
    name = fixture.name
    prefix = name.upper().replace("-", "_")
    keycloak = f"localhost:{ports.keycloak}"
    internal_jwks = f"http://{service}:{ports.keycloak}/realms/{name}/protocol/openid-connect/certs"
    environment = backend_environment(name, prefix, internal_jwks, ports)
    api_url = f"http://localhost:{ports.api}"
    resource = f"{api_url}/mcp"
    issuer = f"http://{keycloak}/realms/{name}"
    item_name = "MCP smoke item"
    with tempfile.TemporaryFile(mode="w+") as output:
        try:
            run_process(
                [str(fixture / "backend/target/debug/migrate")],
                env={**environment, f"{prefix}__DATABASE__URL": database_url(name, "app")},
                check=True,
            )
            environment.update(mcp_environment(prefix, issuer, internal_jwks, resource, ports.api))
            with ready_backend(fixture, environment, output, ports.ops):
                pkce = load_pkce(fixture)
                reconcile_scopes(fixture, issuer, resource)
                token = pkce_login(
                    pkce,
                    issuer,
                    "http://localhost:18888/callback",
                    client_id=f"{name}-mcp",
                    scope="openid items:read",
                    resource=resource,
                )
                check_mcp_claims(token, issuer, resource)
                web_token = pkce_login(
                    pkce,
                    issuer,
                    "http://localhost:5173/auth/callback",
                    client_id=f"{name}-web",
                    scope="openid profile email offline_access",
                )
                create_item(api_url, web_token, item_name)
            # The same valid backend token must fail when its client is absent from the allowlist.
            environment[f"{prefix}__AUTH__AUTHORIZED_PARTIES"] = json.dumps(
                ["another-product-client"]
            )
            with ready_backend(fixture, environment, output, ports.ops):
                check_rest_rejects(api_url, web_token)
                print(
                    "REST: accepted the allowed web azp and rejected it outside the allowlist",
                    flush=True,
                )
                print(
                    f"OAuth: authorization code + PKCE S256, scope items:read, resource {resource}",
                    flush=True,
                )
                check_resource_metadata(api_url, resource, issuer)
                run_connect_example(repository, resource, token, item_name)
        except BaseException:
            output.seek(0)
            print(output.read())
            raise


def run(fixture: Path, repository: Path, reuse_stack: Path | None = None) -> None:
    run_process(
        [
            "cargo",
            "build",
            "--manifest-path",
            str(repository / "rust/Cargo.toml"),
            "-p",
            "baukit-mcp",
            "--example",
            "connect",
        ],
        check=True,
    )
    if reuse_stack is not None:
        info = json.loads(reuse_stack.read_text(encoding="utf-8"))
        service = info.get("service", "stack")
        raw_ports = info["ports"]
        ports = FixturePorts(raw_ports["api"], raw_ports["ops"], raw_ports["keycloak"])
        compose = ["docker", "compose", "--project-name", info["project"]]
        for compose_file in info["compose_files"]:
            compose.extend(["--file", compose_file])
        run_process(
            [
                *compose,
                "exec",
                "--no-TTY",
                service,
                "python3",
                str(Path(__file__).resolve()),
                str(fixture),
                "--service",
                service,
                "--inside",
                f"{ports.api},{ports.ops},{ports.keycloak}",
            ],
            check=True,
        )
        return
    ports = fixture_ports(fixture)
    if ports.keycloak is None:
        raise SystemExit(f"{fixture} has no Keycloak service")
    project = f"baukit-mcp-smoke-{os.getpid()}-{secrets.token_hex(4)}"
    with tempfile.TemporaryDirectory(prefix="baukit-mcp-compose-") as temporary:
        override = Path(temporary) / "compose.yaml"
        mounts = [f"{repository}:{repository}:ro", f"{fixture}:{fixture}:ro"]
        override.write_text(f"""services:
  postgres:
    ports: !reset []
  redis:
    ports: !reset []
  keycloak:
    ports: !reset []
    network_mode: service:smoke
    depends_on:
      smoke:
        condition: service_started
    environment:
      KC_HTTP_PORT: \"{ports.keycloak}\"
      JAVA_OPTS_KC_HEAP: \"-Xms128m -Xmx512m\"
      JAVA_OPTS_APPEND: \"-XX:ActiveProcessorCount=2\"
    cpus: 2
    mem_limit: 1g
  smoke:
{stack_image_yaml()}    command: [sleep, infinity]
    user: \"{container_user()}\"
    working_dir: {json.dumps(str(repository))}
    environment:
      PYTHONDONTWRITEBYTECODE: \"1\"
    volumes: {json.dumps(mounts)}
    cpus: 2
    mem_limit: 1g
""")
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
                [
                    *DOCKER_RETRY,
                    *compose,
                    "up",
                    "--detach",
                    "--wait",
                    "postgres",
                    "keycloak",
                    "redis",
                ],
                check=True,
            )
            run_process(
                [
                    *compose,
                    "exec",
                    "--no-TTY",
                    "smoke",
                    "python3",
                    str(Path(__file__).resolve()),
                    str(fixture),
                    "--inside",
                    f"{ports.api},{ports.ops},{ports.keycloak}",
                ],
                check=True,
            )
        finally:
            run_to_its_end([*compose, "down", "--volumes"], check=True)


def main() -> None:
    end_on_stop_signals()
    parser = argparse.ArgumentParser()
    parser.add_argument("fixture", type=Path)
    parser.add_argument("--inside", metavar="API,OPS,KEYCLOAK")
    parser.add_argument("--reuse-stack", type=Path, metavar="JSON")
    parser.add_argument("--service", default="smoke")
    args = parser.parse_args()
    fixture, repository = args.fixture.resolve(), Path(__file__).resolve().parents[1]
    if args.inside is None:
        reuse = args.reuse_stack
        if reuse is None and os.environ.get("BAUKIT_SHARED_STACK_JSON"):
            reuse = Path(os.environ["BAUKIT_SHARED_STACK_JSON"])
        run(fixture, repository, reuse_stack=reuse.resolve() if reuse is not None else None)
        return
    api, ops, keycloak = (int(port) for port in args.inside.split(","))
    run_backend(fixture, repository, FixturePorts(api, ops, keycloak), service=args.service)


if __name__ == "__main__":
    main()
