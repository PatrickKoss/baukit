#!/usr/bin/env python3
"""Run a generated web client's `e2e/stack` specs against Keycloak and its API."""

from __future__ import annotations

import argparse
import fcntl
import http.client
import json
import os
import re
import secrets
import socket
import subprocess
import sys
import tempfile
import time
import urllib.parse
from collections.abc import Mapping
from http import HTTPStatus
from pathlib import Path
from typing import IO, NamedTuple

from fixture_ports import FixturePorts, fixture_ports
from playwright_stack import DOCKER_RETRY, container_user, stack_image_yaml
from process_runner import end_now, run_process, start_process, stop_signals_held, wait_for_end
from stop_signals import end_on_stop_signals, run_to_its_end

READY_TIMEOUT_SECONDS = 120
STOP_TIMEOUT_SECONDS = 30
WEB_PORT = 5173
FREE_PORTS = Path(__file__).resolve().parents[1] / "deploy" / "platform" / "free_ports.py"
STACK_CPUS = 2
REDIS_SHARED_DBS = 15
SAFE_DB_NAME = re.compile(r"^[a-z][a-z0-9_]+$")


class SharedServices(NamedTuple):
    keycloak_url: str
    keycloak_admin_username: str
    keycloak_admin_password: str
    postgres_url: str
    redis_url: str


class SharedAllocation(NamedTuple):
    db_url: str
    redis_url: str
    realm_name: str


class StackEnvironment(NamedTuple):
    backend: dict[str, str]
    migrate_database_url: str
    web: dict[str, str]
    playwright: dict[str, str]


class RedisDbLease(NamedTuple):
    db_index: int
    lock_file: IO[str]

    def release(self) -> None:
        self.lock_file.close()


def shared_services_from_env(env: Mapping[str, str] | None = None) -> SharedServices | None:
    source = os.environ if env is None else env
    keycloak_url = source.get("BAUKIT_SHARED_KEYCLOAK_URL", "").strip()
    postgres_url = source.get("BAUKIT_SHARED_POSTGRES_URL", "").strip()
    redis_url = source.get("BAUKIT_SHARED_REDIS_URL", "").strip()
    if not (keycloak_url and postgres_url and redis_url):
        return None
    return SharedServices(
        keycloak_url=keycloak_url.rstrip("/"),
        keycloak_admin_username=source.get("BAUKIT_SHARED_KEYCLOAK_ADMIN_USERNAME") or "admin",
        keycloak_admin_password=source.get("BAUKIT_SHARED_KEYCLOAK_ADMIN_PASSWORD") or "admin",
        postgres_url=postgres_url,
        redis_url=redis_url,
    )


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
        if wait_for_end(process, time.monotonic()) is not None:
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
    if wait_for_end(process, time.monotonic() + STOP_TIMEOUT_SECONDS) is None:
        end_now(process)


def env_prefix(fixture: Path) -> str:
    return fixture.name.upper().replace("-", "_")


def deletes_identities(fixture: Path) -> bool:
    """Whether the stack's Keycloak is the fixture's identity admin API.

    Clerk and WorkOS fixtures delete through their hosted API, which refuses a placeholder secret,
    so their image smoke test has to set one. The default secret of a Keycloak fixture matches the
    bundled realm. Compose names the admin URL only for a fixture with a backend service.
    """
    smoke_environment = (fixture / "backend" / "image-smoke.env").read_text()
    return f"{env_prefix(fixture)}__AUTH__IDENTITY_ADMIN_CLIENT_SECRET=" not in smoke_environment


def erasure_state(fixture: Path) -> str:
    """The state the stack lets an erasure reach: a refused credential is retried for hours."""
    return "completed" if deletes_identities(fixture) else "pending"


def app_role(fixture: Path) -> str:
    """The database login of every process of the fixture except `migrate`."""
    return f"{fixture.name.replace('-', '_')}_app"


def compose_database_url(fixture: Path, login: str) -> str:
    return f"postgres://{login}:app@postgres:5432/{fixture.name.replace('-', '_')}"


def backend_environment(fixture: Path, ports: FixturePorts) -> dict[str, str]:
    prefix = env_prefix(fixture)
    environment = os.environ.copy()
    environment.update(
        {
            f"{prefix}__HTTP__PORT": str(ports.api),
            f"{prefix}__OPS__PORT": str(ports.ops),
            f"{prefix}__DATABASE__URL": compose_database_url(fixture, app_role(fixture)),
            f"{prefix}__RATE_LIMIT__REDIS_URL": "redis://redis:6379/",
        }
    )
    if not deletes_identities(fixture):
        # Clerk and WorkOS fixtures need any admin secret to start; sign-in never uses it.
        environment[f"{prefix}__AUTH__IDENTITY_ADMIN_CLIENT_SECRET"] = "stack-test-placeholder"
    return environment


def shared_backend_environment(
    fixture: Path,
    ports: FixturePorts,
    services: SharedServices,
    allocation: SharedAllocation,
) -> dict[str, str]:
    prefix = env_prefix(fixture)
    issuer = f"{services.keycloak_url}/realms/{allocation.realm_name}"
    jwks_uri = f"{issuer}/protocol/openid-connect/certs"
    environment = backend_environment(fixture, ports)
    environment.update(
        {
            f"{prefix}__DATABASE__URL": replace_url_login(allocation.db_url, app_role(fixture)),
            f"{prefix}__RATE_LIMIT__REDIS_URL": allocation.redis_url,
            f"{prefix}__AUTH__ISSUER": issuer,
            f"{prefix}__AUTH__JWKS_URI": jwks_uri,
            f"{prefix}__AUTH__BROWSER_SESSION__INTERNAL_ISSUER": issuer,
            f"{prefix}__MCP__ISSUER": issuer,
            f"{prefix}__MCP__JWKS_URI": jwks_uri,
        }
    )
    if deletes_identities(fixture):
        environment[f"{prefix}__AUTH__IDENTITY_ADMIN_BASE_URL"] = services.keycloak_url
        environment[f"{prefix}__AUTH__IDENTITY_ADMIN_REALM"] = allocation.realm_name
    return environment


def shared_web_environment(
    fixture: Path, ports: FixturePorts, services: SharedServices, realm_name: str
) -> dict[str, str]:
    issuer = f"{services.keycloak_url}/realms/{realm_name}"
    environment = os.environ.copy()
    environment["BAUKIT_WEB_API_URL"] = f"http://localhost:{ports.api}"
    if deletes_identities(fixture):
        environment["BAUKIT_WEB_OIDC_ISSUER"] = issuer
    else:
        environment["BAUKIT_WEB_ENVIRONMENT"] = "local"
        environment["BAUKIT_WEB_LOCAL_OIDC_ISSUER"] = issuer
    return environment


def binary_directory(fixture: Path) -> Path:
    target = os.environ.get("CARGO_TARGET_DIR") or fixture / "backend/target"
    return Path(target).resolve() / "debug"


def web_server_command(web: Path, port: int) -> list[str]:
    if (web / "dist" / "index.html").is_file() and (web / "scripts" / "serve-dist.mjs").is_file():
        return [
            "node",
            "scripts/serve-dist.mjs",
            "--host",
            "localhost",
            "--port",
            str(port),
            "--dir",
            "dist",
        ]
    return ["node", "node_modules/vite/bin/vite.js", "--port", str(port), "--strictPort"]


def unique_database_name() -> str:
    return f"baukit_stack_{os.getpid()}_{secrets.token_hex(4)}"


def validate_database_name(name: str) -> str:
    if not SAFE_DB_NAME.fullmatch(name):
        raise ValueError(f"unsafe ephemeral database name: {name}")
    return name


def replace_url_path(url: str, path: str) -> str:
    parts = urllib.parse.urlsplit(url)
    return urllib.parse.urlunsplit((parts.scheme, parts.netloc, path, parts.query, parts.fragment))


def replace_url_login(url: str, role: str) -> str:
    parts = urllib.parse.urlsplit(url)
    address = parts.netloc.rpartition("@")[2]
    return urllib.parse.urlunsplit(parts._replace(netloc=f"{role}:app@{address}"))


def create_app_role(postgres_url: str, role: str) -> None:
    """Roles belong to the server, so another run may create the same one at this moment."""
    safe_name = validate_database_name(role)
    run_process(
        [
            "psql",
            postgres_url,
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
            f"DO $$ BEGIN CREATE ROLE \"{safe_name}\" LOGIN PASSWORD 'app'; "
            "EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$",
        ],
        check=True,
    )


def create_ephemeral_database(postgres_url: str, db_name: str) -> str:
    safe_name = validate_database_name(db_name)
    run_process(
        ["psql", postgres_url, "-v", "ON_ERROR_STOP=1", "-c", f'CREATE DATABASE "{safe_name}"'],
        check=True,
    )
    return replace_url_path(postgres_url, f"/{safe_name}")


def drop_ephemeral_database(postgres_url: str, db_name: str) -> None:
    safe_name = validate_database_name(db_name)
    run_process(
        [
            "psql",
            postgres_url,
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
            f'DROP DATABASE IF EXISTS "{safe_name}" WITH (FORCE)',
        ],
        check=False,
    )


def redis_lock_directory(redis_url: str) -> Path:
    parsed = urllib.parse.urlsplit(redis_url)
    host = (parsed.hostname or "127.0.0.1").replace(":", "_")
    port = parsed.port or 6379
    cache_root = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    return cache_root / "baukit" / "shared-redis-locks" / f"{host}_{port}"


def acquire_redis_db_lease(redis_url: str) -> RedisDbLease:
    lock_dir = redis_lock_directory(redis_url)
    lock_dir.mkdir(parents=True, exist_ok=True)
    for db_index in range(1, REDIS_SHARED_DBS + 1):
        handle = (lock_dir / f"db-{db_index}.lock").open("a+", encoding="utf-8")
        try:
            fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            handle.close()
            continue
        except BaseException:
            handle.close()
            raise
        return RedisDbLease(db_index=db_index, lock_file=handle)
    raise RuntimeError(f"all {REDIS_SHARED_DBS} shared Redis DB slots are busy for {redis_url}")


def encode_resp_command(*parts: str) -> bytes:
    chunks = [f"*{len(parts)}\r\n".encode()]
    for part in parts:
        encoded = part.encode("utf-8")
        chunks.append(f"${len(encoded)}\r\n".encode())
        chunks.append(encoded + b"\r\n")
    return b"".join(chunks)


def flush_redis_db(redis_url: str, db_index: int) -> None:
    parsed = urllib.parse.urlsplit(redis_url)
    host = parsed.hostname or "127.0.0.1"
    port = parsed.port or 6379
    commands: list[tuple[str, ...]] = []
    if parsed.password is not None:
        if parsed.username:
            commands.append(("AUTH", parsed.username, parsed.password))
        else:
            commands.append(("AUTH", parsed.password))
    commands.append(("SELECT", str(db_index)))
    commands.append(("FLUSHDB",))
    with socket.create_connection((host, port), timeout=5) as conn:
        reader = conn.makefile("rb")
        for command in commands:
            conn.sendall(encode_resp_command(*command))
            reply = reader.readline()
            if not reply.startswith(b"+"):
                raise RuntimeError(f"Redis {command[0]} failed: {reply.decode('utf-8', 'replace')}")


def unique_realm_name(fixture: Path) -> str:
    return f"{fixture.name}-stack-{os.getpid()}-{secrets.token_hex(4)}"


def keycloak_request(
    services: SharedServices,
    method: str,
    path: str,
    *,
    body: bytes | None = None,
    headers: Mapping[str, str] | None = None,
) -> tuple[int, bytes]:
    parsed = urllib.parse.urlsplit(services.keycloak_url)
    if parsed.scheme not in ("http", "https") or not parsed.hostname:
        raise ValueError(
            f"BAUKIT_SHARED_KEYCLOAK_URL must be an http(s) URL: {services.keycloak_url}"
        )
    target_path = f"{parsed.path.rstrip('/')}{path}"
    connection: http.client.HTTPConnection
    if parsed.scheme == "https":
        connection = http.client.HTTPSConnection(parsed.hostname, parsed.port or 443, timeout=30)
    else:
        connection = http.client.HTTPConnection(parsed.hostname, parsed.port or 80, timeout=30)
    try:
        connection.request(method, target_path, body=body, headers=dict(headers or {}))
        response = connection.getresponse()
        return response.status, response.read()
    finally:
        connection.close()


def keycloak_admin_token(services: SharedServices) -> str:
    body = urllib.parse.urlencode(
        {
            "grant_type": "password",
            "client_id": "admin-cli",
            "username": services.keycloak_admin_username,
            "password": services.keycloak_admin_password,
        }
    ).encode("utf-8")
    status, response_body = keycloak_request(
        services,
        "POST",
        "/realms/master/protocol/openid-connect/token",
        body=body,
        headers={"Content-Type": "application/x-www-form-urlencoded"},
    )
    if status != HTTPStatus.OK:
        raise RuntimeError(f"Keycloak admin token request returned {status}")
    payload = json.loads(response_body.decode("utf-8"))
    token = payload.get("access_token")
    if not isinstance(token, str) or not token:
        raise RuntimeError("Keycloak admin token response carried no access_token")
    return token


def create_ephemeral_realm(services: SharedServices, fixture: Path, realm_name: str) -> None:
    realm_path = fixture / "keycloak" / "realm.json"
    realm_data = json.loads(realm_path.read_text(encoding="utf-8"))
    realm_data["realm"] = realm_name
    token = keycloak_admin_token(services)
    status, _ = keycloak_request(
        services,
        "POST",
        "/admin/realms",
        body=json.dumps(realm_data).encode("utf-8"),
        headers={
            "Authorization": f"Bearer {token}",
            "Content-Type": "application/json",
        },
    )
    if status not in (HTTPStatus.CREATED, HTTPStatus.NO_CONTENT, HTTPStatus.OK):
        raise RuntimeError(f"creating Keycloak realm {realm_name} returned {status}")


def delete_ephemeral_realm(services: SharedServices, realm_name: str) -> None:
    token = keycloak_admin_token(services)
    encoded_realm = urllib.parse.quote(realm_name, safe="")
    status, _ = keycloak_request(
        services,
        "DELETE",
        f"/admin/realms/{encoded_realm}",
        headers={"Authorization": f"Bearer {token}"},
    )
    if status not in (HTTPStatus.NO_CONTENT, HTTPStatus.OK, HTTPStatus.NOT_FOUND):
        raise RuntimeError(f"deleting Keycloak realm {realm_name} returned {status}")


def free_loopback_port() -> int:
    result = run_process(
        [sys.executable, str(FREE_PORTS), "1"], capture_output=True, text=True, check=True
    )
    return int(result.stdout)


def run_inside(
    fixture: Path,
    binaries: Path,
    ports: FixturePorts,
    stack_env: StackEnvironment | None = None,
    web_port: int = WEB_PORT,
) -> None:
    environment = backend_environment(fixture, ports) if stack_env is None else stack_env.backend
    migrate_url = (
        compose_database_url(fixture, "app")
        if stack_env is None
        else stack_env.migrate_database_url
    )
    web = fixture / "web"
    web_server_env = os.environ.copy() if stack_env is None else stack_env.web
    pw_env = {
        **os.environ,
        "E2E_WEB_PORT": str(web_port),
        "E2E_REUSE_SERVER": "1",
        "E2E_API_URL": f"http://localhost:{ports.api}",
        "E2E_ERASURE_STATE": erasure_state(fixture),
        **({} if stack_env is None else stack_env.playwright),
    }
    with tempfile.TemporaryFile(mode="w+") as output:
        started: list[subprocess.Popen] = []
        try:
            run_process(
                [str(binaries / "migrate")],
                cwd=fixture,
                env={**environment, f"{env_prefix(fixture)}__DATABASE__URL": migrate_url},
                check=True,
            )
            with stop_signals_held():
                api = start_process(
                    [str(binaries / "api")],
                    cwd=fixture,
                    env=environment,
                    stdout=output,
                    stderr=subprocess.STDOUT,
                )
                started.append(api)
            wait_ready(ports.ops, "/readyz", api)
            with stop_signals_held():
                web_server = start_process(
                    web_server_command(web, web_port),
                    cwd=web,
                    env=web_server_env,
                    stdout=output,
                    stderr=subprocess.STDOUT,
                )
                started.append(web_server)
            wait_ready(web_port, "/", web_server)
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
                env=pw_env,
                check=True,
            )
        except BaseException:
            output.seek(0)
            print(output.read(), flush=True)
            raise
        finally:
            for process in reversed(started):
                stop(process)


def cleanup_shared_resources(
    services: SharedServices,
    realm_name: str | None,
    redis_lease: RedisDbLease | None,
    db_name: str | None,
) -> None:
    cleanup_errors: list[Exception] = []
    if realm_name is not None:
        try:
            delete_ephemeral_realm(services, realm_name)
        except Exception as error:
            cleanup_errors.append(error)
    if redis_lease is not None:
        try:
            flush_redis_db(services.redis_url, redis_lease.db_index)
        except Exception as error:
            cleanup_errors.append(error)
        finally:
            redis_lease.release()
    if db_name is not None:
        try:
            drop_ephemeral_database(services.postgres_url, db_name)
        except Exception as error:
            cleanup_errors.append(error)
    if cleanup_errors:
        print(f"shared stack cleanup warning: {cleanup_errors}", flush=True)


def run_shared(
    fixture: Path, binaries: Path, ports: FixturePorts, services: SharedServices
) -> None:
    db_name = unique_database_name()
    realm_name = unique_realm_name(fixture)
    created_db: str | None = None
    created_realm: str | None = None
    redis_lease: RedisDbLease | None = None
    try:
        redis_lease = acquire_redis_db_lease(services.redis_url)
        create_app_role(services.postgres_url, app_role(fixture))
        db_url = create_ephemeral_database(services.postgres_url, db_name)
        created_db = db_name
        redis_db_url = replace_url_path(services.redis_url, f"/{redis_lease.db_index}")
        flush_redis_db(services.redis_url, redis_lease.db_index)
        create_ephemeral_realm(services, fixture, realm_name)
        created_realm = realm_name

        web_port = free_loopback_port()
        allocation = SharedAllocation(db_url=db_url, redis_url=redis_db_url, realm_name=realm_name)
        stack_env = StackEnvironment(
            backend=shared_backend_environment(fixture, ports, services, allocation),
            migrate_database_url=db_url,
            web=shared_web_environment(fixture, ports, services, realm_name),
            playwright={
                "E2E_KEYCLOAK_URL": services.keycloak_url,
                "E2E_KEYCLOAK_REALM": realm_name,
                "E2E_KEYCLOAK_ADMIN_USERNAME": services.keycloak_admin_username,
                "E2E_KEYCLOAK_ADMIN_PASSWORD": services.keycloak_admin_password,
                "E2E_WEB_PORT": str(web_port),
            },
        )
        run_inside(fixture, binaries, ports, stack_env, web_port=web_port)
    finally:
        cleanup_shared_resources(services, created_realm, redis_lease, created_db)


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
{stack_image_yaml()}    command: [sleep, infinity]
    user: \"{container_user()}\"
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


def compose_command(project: str, compose_files: list[Path]) -> list[str]:
    command = ["docker", "compose", "--project-name", project]
    for compose_file in compose_files:
        command.extend(["--file", str(compose_file)])
    return command


def teardown_stack(info_path: Path) -> None:
    if not info_path.exists():
        return
    info = json.loads(info_path.read_text(encoding="utf-8"))
    compose = compose_command(info["project"], [Path(path) for path in info["compose_files"]])
    override = info.get("override_file")
    try:
        run_to_its_end([*compose, "down", "--volumes", "--remove-orphans"], check=True)
    finally:
        info_path.unlink(missing_ok=True)
        if override:
            Path(override).unlink(missing_ok=True)


def run_stack_exec(compose: list[str], fixture: Path, binaries: Path, ports: FixturePorts) -> None:
    run_process(
        [*DOCKER_RETRY, *compose, "up", "--detach", "--wait", "postgres", "keycloak", "redis"],
        check=True,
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


def run(fixture: Path, repository: Path, keep_stack_info: Path | None = None) -> None:
    binaries = binary_directory(fixture)
    ports = fixture_ports(fixture)
    if ports.keycloak is None:
        raise SystemExit(f"{fixture} has no Keycloak service")
    services = shared_services_from_env()
    if services is not None and keep_stack_info is None:
        run_shared(fixture, binaries, ports, services)
        return
    project = f"baukit-web-session-{os.getpid()}-{secrets.token_hex(4)}"
    if keep_stack_info is None:
        with tempfile.TemporaryDirectory(prefix="baukit-web-session-") as temporary:
            override = Path(temporary) / "compose.yaml"
            override.write_text(compose_override(repository, fixture, binaries, ports.keycloak))
            compose = compose_command(project, [fixture / "compose.yaml", override])
            try:
                run_stack_exec(compose, fixture, binaries, ports)
            finally:
                run_to_its_end([*compose, "down", "--volumes"], check=True)
        return

    info_path = keep_stack_info.resolve()
    info_path.parent.mkdir(parents=True, exist_ok=True)
    override = info_path.with_name(f"{info_path.name}.compose.yaml")
    override.write_text(compose_override(repository, fixture, binaries, ports.keycloak))
    compose_files = [fixture / "compose.yaml", override]
    compose = compose_command(project, compose_files)
    info = {
        "project": project,
        "compose_files": [str(path) for path in compose_files],
        "override_file": str(override),
        "service": "stack",
        "fixture": str(fixture),
        "ports": {
            "api": ports.api,
            "ops": ports.ops,
            "keycloak": ports.keycloak,
        },
    }
    info_path.write_text(json.dumps(info, indent=2) + "\n", encoding="utf-8")
    try:
        run_stack_exec(compose, fixture, binaries, ports)
    except BaseException:
        teardown_stack(info_path)
        raise


def main() -> None:
    end_on_stop_signals()
    parser = argparse.ArgumentParser()
    parser.add_argument("fixture", type=Path, nargs="?")
    parser.add_argument("--inside", type=Path, metavar="BINARIES")
    parser.add_argument("--ports", metavar="API,OPS,KEYCLOAK")
    parser.add_argument("--keep-stack-info", type=Path, metavar="JSON")
    parser.add_argument("--teardown-stack", type=Path, metavar="JSON")
    args = parser.parse_args()
    if args.teardown_stack is not None:
        teardown_stack(args.teardown_stack.resolve())
        return
    if args.fixture is None:
        parser.error("fixture is required unless --teardown-stack is given")
    fixture = args.fixture.resolve()
    if args.inside is not None:
        api, ops, keycloak = (int(port) for port in args.ports.split(","))
        run_inside(fixture, args.inside, FixturePorts(api, ops, keycloak))
    else:
        run(fixture, Path(__file__).resolve().parents[1], keep_stack_info=args.keep_stack_info)


if __name__ == "__main__":
    main()
