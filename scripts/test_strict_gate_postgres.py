import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from test_strict_gate_helpers import gate_function

FAKE_DOCKER = """#!/bin/sh
echo "$*" >>docker-calls
[ "$1" != port ] || echo 127.0.0.1:5999
"""
COMPOSE = """services:
  # postgres: a comment
  migrate:
    image: postgres:1
  postgres:
    restart: unless-stopped
    image: registry.example/vector:18
  after:
    image: postgres:2
"""
SCRIPT = (
    "set -eu\ntest_postgres_ready_attempts=1\n"
    + "".join(
        map(
            gate_function, ("compose_postgres_image", "test_postgres_shell", "start_test_postgres")
        )
    )
    + "start_test_postgres"
)


class StrictGatePostgresTests(unittest.TestCase):
    def start(self, compose):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        (root / "compose.yaml").write_text(compose)
        (root / "docker").write_text(FAKE_DOCKER)
        (root / "docker").chmod(0o755)
        result = run_process(
            ["sh", "-c", SCRIPT],
            cwd=root,
            capture_output=True,
            text=True,
            check=False,
            env={"PATH": f"{root}:/usr/bin:/bin"},
        )
        calls = root / "docker-calls"
        return result, calls.read_text() if calls.exists() else ""

    def test_the_server_runs_the_database_image_of_the_product(self):
        result, calls = self.start(COMPOSE)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(" registry.example/vector:18 -c max_connections=2000 ", calls)

    def test_a_compose_file_without_the_image_stops_the_gate(self):
        result, calls = self.start("services:\n  redis:\n    image: redis:8\n")
        self.assertEqual(result.returncode, 1)
        self.assertIn("no image for its postgres service", result.stderr)
        self.assertEqual(calls, "")


if __name__ == "__main__":
    unittest.main()
