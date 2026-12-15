from __future__ import annotations

import importlib.util
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path(__file__).with_name("web-session-stack.py")
SPEC = importlib.util.spec_from_file_location("web_session_stack", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
STACK = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(STACK)
PORTS = STACK.FixturePorts(api=8180, ops=9190, keycloak=8181)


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
        self.assertIn("--no-install-recommends python3", stack)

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
            ("    APP__AUTH__IDENTITY_ADMIN_BASE_URL: http://keycloak:8080\n", "completed", None),
            ("    APP__AUTH__ISSUER: http://keycloak:8080\n", "pending", "stack-test-placeholder"),
        )
        for compose, state, secret in cases:
            with self.subTest(state=state), tempfile.TemporaryDirectory() as temporary:
                fixture = Path(temporary) / "app"
                fixture.mkdir()
                (fixture / "compose.yaml").write_text(compose)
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
                    patch.object(STACK, "run_process", side_effect=run) as mocked,
                ):
                    if fail_startup:
                        with self.assertRaises(subprocess.CalledProcessError):
                            STACK.run(Path("/repo/fixture"), Path("/repo"))
                    else:
                        STACK.run(Path("/repo/fixture"), Path("/repo"))
                commands = [call.args[0] for call in mocked.call_args_list]
                self.assertEqual(commands[-1][-2:], ["down", "--volumes"])
                self.assertTrue(all("baukit-web-session-" in command[3] for command in commands))


if __name__ == "__main__":
    unittest.main()
