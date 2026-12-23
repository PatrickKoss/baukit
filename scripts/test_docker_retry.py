import importlib.util
import os
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from types import ModuleType
from unittest.mock import patch

from process_runner import run_process, running_process

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts/docker-retry.sh"
FAKE_DOCKER = """#!/bin/sh
case "$1 $*" in
  "run "* | *" up "*)
    echo pull >> "$CALLS"
    if [ "$(wc -l < "$CALLS")" -le "$FAILURES" ]; then
      echo "$FAILURE_TEXT" >&2
      exit 125
    fi
    echo container-id ;;
  "port "*) echo 127.0.0.1:55432 ;;
  "inspect "*) echo true ;;
esac
"""
HELD_UNTIL_RELEASED = """
echo run >> "$CALLS"
while [ -d "$1" ] && [ ! -e "$1/released" ]; do sleep 0.02; done
touch "$1/ended"
echo "$FAILURE_TEXT" >&2
exit 125
"""
STARTED_WITHIN_SECONDS = 20
BAD_GATEWAY = (
    "docker: Error response from daemon: failed to authorize: failed to fetch anonymous token: "
    "unexpected status from GET request to https://auth.docker.io/token?scope=repository: "
    "502 Bad Gateway"
)
PASSING_FAILURES = (
    BAD_GATEWAY,
    "received unexpected HTTP status: 503 Service Unavailable",
    "toomanyrequests: You have reached your unauthenticated pull rate limit.",
    'Head "https://quay.io/v2/a/manifests/1": dial tcp: lookup quay.io: no such host',
    'Get "https://registry-1.docker.io/v2/": net/http: TLS handshake timeout',
    "read tcp 10.0.0.2:4->10.0.0.3:443: read: connection reset by peer",
)
LASTING_FAILURES = (
    "manifest for postgres:0 not found: manifest unknown: manifest unknown",
    "failed to resolve reference docker.io/library/postgres:502: not found",
    "pull access denied for nobody, repository does not exist or may require 'docker login'",
    "unexpected status from HEAD request to https://ghcr.io/v2/a/manifests/1: 403 Forbidden",
    "failed to bind host port 127.0.0.1:502: address already in use",
    "dial unix /var/run/docker.sock: connect: connection refused",
)
STARTERS = (
    ("postgres", "start_shared_postgres"),
    ("redis", "start_shared_redis"),
    ("keycloak", "start_shared_keycloak"),
)


def load(name: str) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name, ROOT / f"scripts/{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class DockerRetryTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.calls = self.root / "calls"
        programs = self.root / "bin"
        programs.mkdir()
        for name, text in (("docker", FAKE_DOCKER), ("curl", "#!/bin/sh\n")):
            (programs / name).write_text(text)
            (programs / name).chmod(0o755)
        self.environment = {
            **os.environ,
            "PATH": f"{programs}:{os.environ['PATH']}",
            "CALLS": str(self.calls),
            "DOCKER_RETRY_DELAY_SECONDS": "0",
        }

    def run_failing(
        self, command: list[str], failures: int, text: str
    ) -> tuple[subprocess.CompletedProcess, int]:
        self.calls.unlink(missing_ok=True)
        result = run_process(
            command,
            cwd=ROOT,
            env={**self.environment, "FAILURES": str(failures), "FAILURE_TEXT": text},
            capture_output=True,
            text=True,
        )
        return result, len(self.calls.read_text().splitlines())

    def docker_run(self, failures: int, text: str) -> tuple[subprocess.CompletedProcess, int]:
        return self.run_failing(["bash", str(SCRIPT), "docker", "run", "image"], failures, text)

    def test_a_registry_or_network_error_is_retried_and_its_reason_printed(self) -> None:
        for text in PASSING_FAILURES:
            with self.subTest(text):
                result, calls = self.docker_run(1, text)
                self.assertEqual((result.returncode, calls), (0, 2), result.stderr)
                self.assertEqual(result.stdout, "container-id\n")
                self.assertRegex(result.stderr, r"attempt 1 of 3 failed .*: ")
                self.assertEqual(result.stderr.count(text), 2)

    def test_another_error_fails_at_once_with_its_status(self) -> None:
        for text in LASTING_FAILURES:
            with self.subTest(text):
                result, calls = self.docker_run(1, text)
                self.assertEqual((result.returncode, calls), (125, 1))
                self.assertEqual(result.stderr, f"{text}\n")

    def test_the_command_runs_three_times_at_most(self) -> None:
        result, calls = self.docker_run(5, BAD_GATEWAY)
        self.assertEqual((result.returncode, calls), (125, 3))

    def test_a_stopped_script_waits_for_its_command_and_does_not_rerun_it(self) -> None:
        with running_process(
            ["bash", str(SCRIPT), "sh", "-c", HELD_UNTIL_RELEASED, "sh", str(self.root)],
            env={**self.environment, "FAILURE_TEXT": BAD_GATEWAY},
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        ) as script:
            ends = time.monotonic() + STARTED_WITHIN_SECONDS
            while not self.calls.exists() and time.monotonic() < ends:
                time.sleep(0.02)
            script.terminate()
            (self.root / "released").touch()
            status = script.wait(STARTED_WITHIN_SECONDS)
            self.assertTrue((self.root / "ended").exists())
        self.assertEqual((status, self.calls.read_text()), (143, "run\n"))

    def test_the_shared_servers_survive_one_bad_answer_of_the_registry(self) -> None:
        for name, starter in STARTERS:
            command = f"set -eu; . scripts/nextest-{name}.sh; {starter} caller"
            with self.subTest(name):
                result, calls = self.run_failing(["sh", "-c", command], 1, BAD_GATEWAY)
                self.assertEqual((result.returncode, calls), (0, 2), result.stderr)
                result, calls = self.run_failing(["sh", "-c", command], 1, LASTING_FAILURES[0])
                self.assertEqual((result.returncode, calls), (125, 1), result.stderr)

    def test_the_session_stack_survives_one_bad_answer_of_the_registry(self) -> None:
        stack = load("web-session-stack")
        ports = stack.FixturePorts(8180, 9190, 8181)
        environment = {**self.environment, "FAILURES": "1", "FAILURE_TEXT": BAD_GATEWAY}
        with patch.dict(os.environ, environment):
            stack.run_stack_exec(["docker", "compose"], self.root, self.root, ports)
        self.assertEqual(len(self.calls.read_text().splitlines()), 2)


if __name__ == "__main__":
    unittest.main()
