from __future__ import annotations

import http.server
import importlib.util
import json
import socket
import subprocess
import tempfile
import threading
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import IO
from unittest.mock import MagicMock, patch

SCRIPT = Path(__file__).with_name("web-session-stack.py")
SPEC = importlib.util.spec_from_file_location("web_session_stack", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
STACK = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(STACK)
MCP_SCRIPT = Path(__file__).with_name("mcp-remote-smoke.py")
MCP_SPEC = importlib.util.spec_from_file_location("mcp_remote_smoke_shared", MCP_SCRIPT)
assert MCP_SPEC is not None and MCP_SPEC.loader is not None
MCP = importlib.util.module_from_spec(MCP_SPEC)
MCP_SPEC.loader.exec_module(MCP)
SMOKE_TEMPLATE = (
    SCRIPT.parents[1] / "templates" / "backend" / "__auth__" / "backend" / "image-smoke.env"
)
PORTS = STACK.FixturePorts(api=8180, ops=9190, keycloak=8181)
PG_URL = "postgres://postgres:postgres@127.0.0.1:5432/postgres"


def write_smoke_environment(fixture: Path, content: str) -> None:
    (fixture / "backend").mkdir(parents=True, exist_ok=True)
    (fixture / "backend" / "image-smoke.env").write_text(content, encoding="utf-8")


def render_smoke_environment(template: str, provider: str) -> str:
    before, conditional = template.split("{% if context.auth_oidc %}")
    keycloak, rest = conditional.split("{% else %}")
    hosted, after = rest.split("{% endif %}", 1)
    branch = keycloak if provider == "oidc" else hosted
    return (before + branch + after).replace("{{ context.app_env }}", "APP")


def _start_fake_keycloak(
    test_case: unittest.TestCase,
) -> tuple[int, list[tuple[str, str, str | None, dict[str, object] | None]]]:
    events: list[tuple[str, str, str | None, dict[str, object] | None]] = []

    class KeycloakHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, _format: str, *_args: object) -> None:
            return

        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length).decode("utf-8")
            auth = self.headers.get("Authorization")
            if self.path == "/realms/master/protocol/openid-connect/token":
                events.append(("POST", self.path, auth, None))
                payload = json.dumps({"access_token": "admin-tok"}).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
                return
            if self.path == "/admin/realms":
                events.append(("POST", self.path, auth, json.loads(raw)))
                self.send_response(201)
                self.end_headers()
                return
            self.send_response(404)
            self.end_headers()

        def do_DELETE(self) -> None:
            events.append(("DELETE", self.path, self.headers.get("Authorization"), None))
            self.send_response(204)
            self.end_headers()

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), KeycloakHandler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    test_case.addCleanup(server.server_close)
    test_case.addCleanup(server.shutdown)
    return server.server_address[1], events


def _read_resp_frame(reader: IO[bytes]) -> list[str] | None:
    header = reader.readline()
    if not header or not header.startswith(b"*"):
        return None
    count = int(header[1:].strip())
    parts: list[str] = []
    for _ in range(count):
        size_line = reader.readline()
        size = int(size_line[1:].strip())
        data = reader.read(size)
        reader.read(2)
        parts.append(data.decode("utf-8"))
    return parts


class FreeLoopbackPortTests(unittest.TestCase):
    def test_the_port_lies_below_the_range_that_docker_and_the_kernel_hand_out(self) -> None:
        self.assertIn(STACK.free_loopback_port(), range(20000, 25000))


def _start_fake_redis(test_case: unittest.TestCase) -> tuple[int, list[list[str]]]:
    commands: list[list[str]] = []
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind(("127.0.0.1", 0))
    sock.listen(5)
    port = sock.getsockname()[1]
    stop_event = threading.Event()

    def serve() -> None:
        sock.settimeout(0.2)
        while not stop_event.is_set():
            try:
                client, _ = sock.accept()
            except TimeoutError:
                continue
            except OSError:
                break
            with client:
                reader = client.makefile("rb")
                while True:
                    parts = _read_resp_frame(reader)
                    if parts is None:
                        break
                    commands.append(parts)
                    client.sendall(b"+OK\r\n")

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    test_case.addCleanup(sock.close)
    test_case.addCleanup(stop_event.set)
    return port, commands


@contextmanager
def stack_commands_go_to(runner: MagicMock) -> Iterator[MagicMock]:
    with (
        patch.object(STACK, "run_process", runner),
        patch.object(STACK, "run_to_its_end", runner),
    ):
        yield runner


class WebSessionStackTest(unittest.TestCase):
    def setUp(self) -> None:
        user = patch.object(STACK, "container_user", return_value="1000:1000")
        user.start()
        self.addCleanup(user.stop)

    def test_override_publishes_no_host_ports_and_shares_the_keycloak_network(self) -> None:
        override = STACK.compose_override(
            Path("/repo"), Path("/repo/fixture"), Path("/cargo/target/debug"), PORTS.keycloak
        )
        self.assertEqual(override.count("ports: !reset []"), 3)
        self.assertIn("network_mode: service:stack", override)
        self.assertIn('"/repo:/repo:ro"', override)
        self.assertIn('"/repo/fixture:/repo/fixture"', override)
        self.assertIn('"/cargo/target/debug:/cargo/target/debug:ro"', override)
        self.assertIn('KC_HTTP_PORT: "8181"', override)

    def test_stack_gives_chromium_more_than_the_default_shared_memory(self) -> None:
        override = STACK.compose_override(
            Path("/repo"), Path("/repo/fixture"), Path("/cargo/target/debug"), PORTS.keycloak
        )
        stack = override.split("  stack:\n", 1)[1]
        self.assertIn("    shm_size: 1g\n", stack)

    def test_stack_builds_python_onto_the_pinned_playwright_image(self) -> None:
        override = STACK.compose_override(
            Path("/repo"), Path("/repo/fixture"), Path("/cargo/target/debug"), PORTS.keycloak
        )
        stack = override.split("  stack:\n", 1)[1]
        self.assertIn("    image: localhost/baukit-playwright-python:", stack)
        self.assertIn("        FROM mcr.microsoft.com/playwright:v1.66.0-noble@sha256:", stack)
        self.assertIn("COPY --from=docker.io/library/python:", stack)

    def test_binaries_follow_the_cargo_target_directory(self) -> None:
        fixture = Path("/repo/fixture")
        with patch.dict(STACK.os.environ, {"CARGO_TARGET_DIR": "/cargo/target"}):
            self.assertEqual(STACK.binary_directory(fixture), Path("/cargo/target/debug"))
        with patch.dict(STACK.os.environ, {"CARGO_TARGET_DIR": ""}):
            self.assertEqual(
                STACK.binary_directory(fixture), Path("/repo/fixture/backend/target/debug")
            )

    def test_only_the_keycloak_flavor_keeps_its_admin_secret_and_completes_erasure(self) -> None:
        cases = (
            ("oidc", "completed", None),
            ("clerk", "pending", "stack-test-placeholder"),
            ("workos", "pending", "stack-test-placeholder"),
        )
        template = SMOKE_TEMPLATE.read_text(encoding="utf-8")
        for provider, state, secret in cases:
            with self.subTest(provider=provider), tempfile.TemporaryDirectory() as temporary:
                fixture = Path(temporary) / "app"
                write_smoke_environment(fixture, render_smoke_environment(template, provider))
                with patch.dict(STACK.os.environ, {}, clear=True):
                    environment = STACK.backend_environment(fixture, PORTS)
                self.assertEqual(STACK.erasure_state(fixture), state)
                self.assertEqual(environment.get("APP__AUTH__IDENTITY_ADMIN_CLIENT_SECRET"), secret)
                self.assertEqual(environment["APP__HTTP__PORT"], "8180")
                self.assertEqual(environment["APP__OPS__PORT"], "9190")

    def test_playwright_workers_match_the_stack_cpus(self) -> None:
        override = STACK.compose_override(
            Path("/repo"), Path("/repo/fixture"), Path("/cargo/target/debug"), PORTS.keycloak
        )
        self.assertIn(f"    cpus: {STACK.STACK_CPUS}\n", override.split("  stack:\n", 1)[1])

    def test_stack_is_torn_down_even_when_startup_fails(self) -> None:
        for fail_startup in (False, True):
            with self.subTest(fail_startup=fail_startup):

                def run(command: list[str], fail: bool = fail_startup, **_kwargs: object) -> None:
                    if fail and "up" in command:
                        raise subprocess.CalledProcessError(1, command)

                with (
                    patch.object(STACK, "fixture_ports", return_value=PORTS),
                    stack_commands_go_to(MagicMock(side_effect=run)) as mocked,
                ):
                    if fail_startup:
                        with self.assertRaises(subprocess.CalledProcessError):
                            STACK.run(Path("/repo/fixture"), Path("/repo"))
                    else:
                        STACK.run(Path("/repo/fixture"), Path("/repo"))
                commands = [call.args[0] for call in mocked.call_args_list]
                self.assertEqual(commands[-1][-2:], ["down", "--volumes"])
                projects = [command[command.index("--project-name") + 1] for command in commands]
                self.assertTrue(all("baukit-web-session-" in project for project in projects))

    def test_keep_stack_info_hands_off_to_mcp_smoke_and_teardown_cleans_up(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            info_path = Path(temporary) / "shared-stack.json"
            with (
                patch.object(STACK, "fixture_ports", return_value=PORTS),
                stack_commands_go_to(MagicMock()) as stack_run,
            ):
                STACK.run(Path("/repo/fixture"), Path("/repo"), keep_stack_info=info_path)

            stack_commands = [call.args[0] for call in stack_run.call_args_list]
            self.assertEqual(len(stack_commands), 2)
            self.assertIn("up", stack_commands[0])
            self.assertIn("exec", stack_commands[1])
            self.assertTrue(info_path.is_file())
            info = json.loads(info_path.read_text(encoding="utf-8"))
            override_path = Path(info["override_file"])
            self.assertTrue(override_path.is_file())
            self.assertEqual(info["service"], "stack")
            self.assertEqual(info["ports"], {"api": 8180, "ops": 9190, "keycloak": 8181})

            with patch.object(MCP, "run_process") as mcp_run:
                MCP.run(Path("/repo/fixture"), Path("/repo"), reuse_stack=info_path)

            mcp_commands = [call.args[0] for call in mcp_run.call_args_list]
            self.assertEqual(len(mcp_commands), 2)
            self.assertEqual(mcp_commands[0][:2], ["cargo", "build"])
            exec_cmd = mcp_commands[1]
            self.assertEqual(exec_cmd[:4], ["docker", "compose", "--project-name", info["project"]])
            self.assertIn("exec", exec_cmd)
            self.assertIn("--service", exec_cmd)
            self.assertEqual(exec_cmd[exec_cmd.index("--service") + 1], "stack")
            self.assertEqual(exec_cmd[-1], "8180,9190,8181")

            with stack_commands_go_to(MagicMock()) as teardown_run:
                STACK.teardown_stack(info_path)
                STACK.teardown_stack(info_path)

            teardown_commands = [call.args[0] for call in teardown_run.call_args_list]
            self.assertEqual(len(teardown_commands), 1)
            self.assertEqual(teardown_commands[0][-3:], ["down", "--volumes", "--remove-orphans"])
            self.assertFalse(info_path.exists())
            self.assertFalse(override_path.exists())

    def test_keep_stack_info_tears_down_and_removes_files_when_exec_fails(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            info_path = Path(temporary) / "shared-stack.json"

            def fail_exec(command: list[str], **_kwargs: object) -> None:
                if "exec" in command:
                    raise subprocess.CalledProcessError(1, command)

            with (
                patch.object(STACK, "fixture_ports", return_value=PORTS),
                stack_commands_go_to(MagicMock(side_effect=fail_exec)) as mocked,
                self.assertRaises(subprocess.CalledProcessError),
            ):
                STACK.run(Path("/repo/fixture"), Path("/repo"), keep_stack_info=info_path)

            commands = [call.args[0] for call in mocked.call_args_list]
            self.assertEqual(commands[-1][-3:], ["down", "--volumes", "--remove-orphans"])
            self.assertFalse(info_path.exists())
            self.assertFalse(info_path.with_name(f"{info_path.name}.compose.yaml").exists())

    def test_web_server_command_prefers_serve_dist_when_prebuilt(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            web = Path(temporary)
            self.assertEqual(
                STACK.web_server_command(web, 5173),
                ["node", "node_modules/vite/bin/vite.js", "--port", "5173", "--strictPort"],
            )
            (web / "dist").mkdir()
            (web / "dist" / "index.html").write_text("<!doctype html>\n", encoding="utf-8")
            (web / "scripts").mkdir()
            (web / "scripts" / "serve-dist.mjs").write_text("// server\n", encoding="utf-8")
            self.assertEqual(
                STACK.web_server_command(web, 5173),
                [
                    "node",
                    "scripts/serve-dist.mjs",
                    "--host",
                    "localhost",
                    "--port",
                    "5173",
                    "--dir",
                    "dist",
                ],
            )

    def test_shared_services_require_all_three_env_vars(self) -> None:
        self.assertIsNone(STACK.shared_services_from_env({}))
        self.assertIsNone(
            STACK.shared_services_from_env(
                {
                    "BAUKIT_SHARED_KEYCLOAK_URL": "http://127.0.0.1:8081",
                    "BAUKIT_SHARED_POSTGRES_URL": PG_URL,
                }
            )
        )
        services = STACK.shared_services_from_env(
            {
                "BAUKIT_SHARED_KEYCLOAK_URL": "http://127.0.0.1:8081/",
                "BAUKIT_SHARED_POSTGRES_URL": PG_URL,
                "BAUKIT_SHARED_REDIS_URL": "redis://127.0.0.1:6379",
                "BAUKIT_SHARED_KEYCLOAK_ADMIN_USERNAME": "kc-admin",
                "BAUKIT_SHARED_KEYCLOAK_ADMIN_PASSWORD": "kc-secret",
            }
        )
        assert services is not None
        self.assertEqual(services.keycloak_url, "http://127.0.0.1:8081")
        self.assertEqual(services.keycloak_admin_username, "kc-admin")
        self.assertEqual(services.keycloak_admin_password, "kc-secret")

    def test_keycloak_request_rejects_non_http_schemes(self) -> None:
        services = STACK.shared_services_from_env(
            {
                "BAUKIT_SHARED_KEYCLOAK_URL": "file:///etc/passwd",
                "BAUKIT_SHARED_POSTGRES_URL": PG_URL,
                "BAUKIT_SHARED_REDIS_URL": "redis://127.0.0.1:6379",
            }
        )
        assert services is not None
        with self.assertRaisesRegex(ValueError, "must be an http\\(s\\) URL"):
            STACK.keycloak_request(services, "GET", "/admin/realms")

    def test_redis_db_lease_isolates_concurrent_callers_and_reuses_released_slot(self) -> None:
        redis_url = "redis://127.0.0.1:6379"
        with (
            tempfile.TemporaryDirectory() as cache_dir,
            patch.dict(STACK.os.environ, {"XDG_CACHE_HOME": cache_dir}, clear=False),
        ):
            first = STACK.acquire_redis_db_lease(redis_url)
            second = STACK.acquire_redis_db_lease(redis_url)
            self.assertNotEqual(first.db_index, second.db_index)
            first_index = first.db_index
            first.release()
            reused = STACK.acquire_redis_db_lease(redis_url)
            self.assertEqual(reused.db_index, first_index)

            held = [second, reused]
            try:
                while len(held) < STACK.REDIS_SHARED_DBS:
                    held.append(STACK.acquire_redis_db_lease(redis_url))
                self.assertEqual(len({lease.db_index for lease in held}), STACK.REDIS_SHARED_DBS)
                with self.assertRaisesRegex(RuntimeError, "shared Redis DB slots are busy"):
                    STACK.acquire_redis_db_lease(redis_url)
            finally:
                for lease in held:
                    lease.release()

    def test_run_inside_launches_serve_dist_when_built(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            fixture = Path(temporary) / "app"
            web = fixture / "web"
            (web / "dist").mkdir(parents=True)
            (web / "dist" / "index.html").write_text("<!doctype html>\n", encoding="utf-8")
            (web / "scripts").mkdir(parents=True)
            (web / "scripts" / "serve-dist.mjs").write_text("// server\n", encoding="utf-8")
            write_smoke_environment(fixture, "APP__AUTH__AUDIENCE=app-backend\n")
            started_commands: list[list[str]] = []

            def fake_start(command: list[str], **_kwargs: object) -> MagicMock:
                started_commands.append(command)
                proc = MagicMock()
                proc.args = command
                proc.poll.return_value = None
                return proc

            with (
                stack_commands_go_to(MagicMock()) as run_mock,
                patch.object(STACK, "start_process", side_effect=fake_start),
                patch.object(STACK, "wait_ready"),
                patch.object(STACK, "stop") as stop_mock,
            ):
                STACK.run_inside(fixture, Path("/bins"), PORTS)

            self.assertEqual(started_commands[0], ["/bins/api"])
            self.assertEqual(
                started_commands[1],
                [
                    "node",
                    "scripts/serve-dist.mjs",
                    "--host",
                    "localhost",
                    "--port",
                    str(STACK.WEB_PORT),
                    "--dir",
                    "dist",
                ],
            )
            self.assertEqual(run_mock.call_count, 2)
            self.assertEqual(stop_mock.call_count, 2)

    def _assert_shared_services_result(
        self,
        kc_port: int,
        redis_port: int,
        recorded: dict[str, object],
    ) -> None:
        psql_commands = recorded["psql"]
        redis_commands = recorded["redis"]
        kc_events = recorded["kc"]
        captured_env = recorded["env"]
        assert isinstance(psql_commands, list)
        assert isinstance(redis_commands, list)
        assert isinstance(kc_events, list)
        assert isinstance(captured_env, list)
        self.assertEqual(len(psql_commands), 3)
        self.assertIn('CREATE ROLE "demo_app_app" LOGIN', psql_commands[0][-1])
        db_name = psql_commands[1][-1].split('"')[1]
        self.assertIn("CREATE DATABASE", psql_commands[1][-1])
        self.assertIn(f'DROP DATABASE IF EXISTS "{db_name}" WITH (FORCE)', psql_commands[2][-1])
        self.assertEqual(
            redis_commands,
            [["SELECT", "1"], ["FLUSHDB"], ["SELECT", "1"], ["FLUSHDB"]],
        )
        created = [
            (auth, payload)
            for method, path, auth, payload in kc_events
            if method == "POST" and path == "/admin/realms"
        ]
        self.assertEqual(len(created), 1)
        self.assertEqual(created[0][0], "Bearer admin-tok")
        realm_name = created[0][1]["realm"]
        self.assertTrue(realm_name.startswith("demo-app-stack-"))
        deleted = [(path, auth) for method, path, auth, _ in kc_events if method == "DELETE"]
        self.assertEqual(deleted, [(f"/admin/realms/{realm_name}", "Bearer admin-tok")])

        stack_env, web_port = captured_env[0]
        assert isinstance(stack_env, STACK.StackEnvironment)
        assert isinstance(web_port, int)
        self.assertGreater(web_port, 0)
        expected_issuer = f"http://127.0.0.1:{kc_port}/realms/{realm_name}"
        self.assertEqual(
            stack_env.backend["DEMO_APP__DATABASE__URL"],
            f"postgres://demo_app_app:app@127.0.0.1:5432/{db_name}",
        )
        self.assertEqual(
            stack_env.migrate_database_url,
            f"postgres://postgres:postgres@127.0.0.1:5432/{db_name}",
        )
        self.assertEqual(
            stack_env.backend["DEMO_APP__RATE_LIMIT__REDIS_URL"],
            f"redis://127.0.0.1:{redis_port}/1",
        )
        self.assertEqual(stack_env.backend["DEMO_APP__AUTH__ISSUER"], expected_issuer)
        self.assertEqual(stack_env.backend["DEMO_APP__AUTH__IDENTITY_ADMIN_REALM"], realm_name)
        self.assertEqual(stack_env.web["BAUKIT_WEB_OIDC_ISSUER"], expected_issuer)
        self.assertEqual(stack_env.playwright["E2E_KEYCLOAK_REALM"], realm_name)
        self.assertEqual(stack_env.playwright["E2E_KEYCLOAK_URL"], f"http://127.0.0.1:{kc_port}")
        self.assertEqual(stack_env.playwright["E2E_WEB_PORT"], str(web_port))

    def _run_shared_services_case(self, *, fail_run: bool) -> None:
        kc_port, kc_events = _start_fake_keycloak(self)
        redis_port, redis_commands = _start_fake_redis(self)
        psql_commands: list[list[str]] = []
        captured_env: list[object] = []

        def fake_run_process(command: list[str], **_kwargs: object) -> None:
            psql_commands.append(command)

        def fake_run_inside(
            _fixture: Path,
            _binaries: Path,
            _ports: object,
            stack_env: object = None,
            web_port: int = STACK.WEB_PORT,
        ) -> None:
            captured_env.append((stack_env, web_port))
            if fail_run:
                raise RuntimeError("playwright failed")

        with tempfile.TemporaryDirectory() as temporary:
            temp_root = Path(temporary)
            fixture = temp_root / "demo-app"
            (fixture / "keycloak").mkdir(parents=True)
            write_smoke_environment(fixture, "DEMO_APP__AUTH__AUDIENCE=demo-app-backend\n")
            (fixture / "keycloak" / "realm.json").write_text(
                json.dumps({"realm": "demo-app", "enabled": True}),
                encoding="utf-8",
            )
            shared_env = {
                "XDG_CACHE_HOME": str(temp_root / "cache"),
                "BAUKIT_SHARED_KEYCLOAK_URL": f"http://127.0.0.1:{kc_port}",
                "BAUKIT_SHARED_POSTGRES_URL": PG_URL,
                "BAUKIT_SHARED_REDIS_URL": f"redis://127.0.0.1:{redis_port}",
            }
            with (
                patch.dict(STACK.os.environ, shared_env, clear=False),
                patch.object(STACK, "fixture_ports", return_value=PORTS),
                patch.object(STACK, "free_loopback_port", return_value=20001),
                stack_commands_go_to(MagicMock(side_effect=fake_run_process)),
                patch.object(STACK, "run_inside", side_effect=fake_run_inside),
            ):
                if fail_run:
                    with self.assertRaisesRegex(RuntimeError, "playwright failed"):
                        STACK.run(fixture, Path("/repo"))
                else:
                    STACK.run(fixture, Path("/repo"))

        self._assert_shared_services_result(
            kc_port,
            redis_port,
            {
                "psql": psql_commands,
                "redis": redis_commands,
                "kc": kc_events,
                "env": captured_env,
            },
        )

    def test_shared_services_isolate_and_cleanup_on_success(self) -> None:
        self._run_shared_services_case(fail_run=False)

    def test_shared_services_isolate_and_cleanup_on_failure(self) -> None:
        self._run_shared_services_case(fail_run=True)


if __name__ == "__main__":
    unittest.main()
