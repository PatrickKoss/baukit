import importlib.util
import os
import re
import subprocess
import sys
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
  "image "*) exit 1 ;;
  "run "* | *" up "* | "build "* | "pull "*)
    number=$(flock "$CALLS.lock" sh -c 'echo pull >> "$CALLS"; wc -l < "$CALLS"')
    if [ "$number" -le "$FAILURES" ]; then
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
DIGEST = f"sha256:{'1' * 64}"
MISSING_BY_DIGEST = (
    f"ERROR: failed to solve: quay.io/a:1@{DIGEST}: not found",
    "ERROR: failed to solve: unexpected status from HEAD request to "
    f"https://public.ecr.aws/v2/a/blobs/{DIGEST}: 401 Unauthorized",
)
STARTERS = (
    ("postgres", "start_shared_postgres"),
    ("redis", "start_shared_redis"),
    ("keycloak", "start_shared_keycloak"),
)
START_POSTGRES = """
import runpy, sys
sys.path.insert(0, "scripts")
check = runpy.run_path("scripts/check-migrations.py")
with check["postgres"]("postgres:18"):
    pass
"""


def load(name: str) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name, ROOT / f"scripts/{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


PLATFORM = ROOT / "deploy/platform"
IMAGE_BUILDERS = (
    ("e2e/run.sh", "build_echo_images", 4),
    ("e2e/run.sh", "prepare_snapshot", 1),
    ("e2e/persistent.sh", "install_echo", 1),
    ("platform-lifecycle.sh", "build_snapshot", 1),
)
PLATFORM_STUBS = """
set -euo pipefail
repo_root=$PWD platform_dir=$PWD/deploy/platform e2e_dir=$PWD/deploy/platform/e2e
baukit_checkout=$WORK context=k3d-demo echo_namespace=e2e cluster_name=demo
state_dir=$WORK/state git_root=$WORK/git
echo_image=e echo_next_image=n echo_faulty_image=f echo_fading_image=d web_image=w
snapshot_image=s snapshot_container=c git_port=1
mkdir -p "$WORK/.git" "$WORK/deploy/platform"
git() { [ "$1" != clone ] || mkdir -p "${!#}"; }
snapshot_tree() { :; }
remove_snapshot() { :; }
k3d_gateway() { :; }
run_snapshot_container() { :; }
wait_for_snapshot() { :; }
k3d() { :; }
helm() { :; }
kustomize() { echo "kind: Skipped"; }
kubectl() { cat >/dev/null; }
"""


def shell_function(script: Path, name: str) -> str:
    match = re.search(rf"^{name}\(\) {{\n.*?^}}\n", script.read_text(), re.MULTILINE | re.DOTALL)
    assert match is not None, f"{script} has no function {name}"
    return match.group(0)


class DockerRetryTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.calls = self.root / "calls"
        programs = self.root / "bin"
        programs.mkdir()
        for name, text in (
            ("docker", FAKE_DOCKER),
            ("curl", "#!/bin/sh\n"),
            ("node", "#!/bin/sh\n"),
        ):
            (programs / name).write_text(text)
            (programs / name).chmod(0o755)
        self.environment = {
            **os.environ,
            "PATH": f"{programs}:{os.environ['PATH']}",
            "CALLS": str(self.calls),
            "DOCKER_RETRY_DELAY_SECONDS": "0",
            "WORK": str(self.root),
            "KUBECONFIG": str(self.root / "no-cluster"),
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

    def test_the_repository_and_its_products_retry_with_the_same_code(self) -> None:
        template = ROOT / "templates/common/scripts/docker-retry.sh"
        self.assertEqual(SCRIPT.read_text(), template.read_text())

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

    def test_an_image_reported_missing_by_digest_is_asked_for_once_more(self) -> None:
        self.environment["DOCKER_RETRY_DELAY_SECONDS"] = "1000"
        for text in MISSING_BY_DIGEST:
            with self.subTest(text):
                result, calls = self.docker_run(1, text)
                self.assertEqual((result.returncode, calls), (0, 2), result.stderr)
                result, calls = self.docker_run(5, text)
                self.assertEqual((result.returncode, calls), (125, 2), result.stderr)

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

    def test_the_migration_check_survives_one_bad_answer_of_the_registry(self) -> None:
        for text, status, pulls in ((BAD_GATEWAY, 0, 2), (LASTING_FAILURES[0], 1, 1)):
            with self.subTest(text):
                command = [sys.executable, "-c", START_POSTGRES]
                result, calls = self.run_failing(command, 1, text)
                self.assertEqual((result.returncode, calls), (status, pulls), result.stderr)

    def test_the_runbook_check_survives_one_bad_answer_of_the_registry(self) -> None:
        with tempfile.TemporaryDirectory() as runbooks:
            command = ["bash", "scripts/runbook-queries.sh", runbooks]
            _, calls = self.run_failing(command, 1, BAD_GATEWAY)
            self.assertEqual(calls, 3)
            result, calls = self.run_failing(command, 1, LASTING_FAILURES[0])
            self.assertEqual((result.returncode, calls), (125, 1), result.stderr)

    def test_the_session_stack_survives_one_bad_answer_of_the_registry(self) -> None:
        stack = load("web-session-stack")
        ports = stack.FixturePorts(8180, 9190, 8181)
        environment = {**self.environment, "FAILURES": "1", "FAILURE_TEXT": BAD_GATEWAY}
        with patch.dict(os.environ, environment):
            stack.run_stack_exec(["docker", "compose"], self.root, self.root, ports)
        self.assertEqual(len(self.calls.read_text().splitlines()), 2)

    def test_the_platform_images_survive_one_bad_answer_of_the_registry(self) -> None:
        for script, function, builds in IMAGE_BUILDERS:
            body = shell_function(PLATFORM / script, function)
            command = ["bash", "-c", f"{PLATFORM_STUBS}\n{body}\n{function}"]
            with self.subTest(function):
                result, calls = self.run_failing(command, 1, BAD_GATEWAY)
                self.assertEqual((result.returncode, calls), (0, builds + 1), result.stderr)
                result, calls = self.run_failing(command, 1, LASTING_FAILURES[0])
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(calls, builds, result.stderr)

    def test_the_second_tab_check_survives_one_bad_answer_of_the_registry(self) -> None:
        command = ["bash", "scripts/keycloak-second-tab.sh"]
        _, calls = self.run_failing(command, 1, BAD_GATEWAY)
        self.assertEqual(calls, 3)
        result, calls = self.run_failing(command, 1, LASTING_FAILURES[0])
        self.assertEqual((result.returncode, calls), (125, 1), result.stderr)

    def test_the_wal_measurement_survives_one_bad_answer_of_the_registry(self) -> None:
        create = "import runpy; runpy.run_path('scripts/measure-postgres-wal.py')['Server']"
        command = [sys.executable, "-c", f"{create}('v', 'postgres:18', {{}}).create()"]
        _, calls = self.run_failing(command, 1, BAD_GATEWAY)
        self.assertEqual(calls, 2)
        result, calls = self.run_failing(command, 1, LASTING_FAILURES[0])
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(calls, 1)

    def test_the_media_grant_check_survives_one_bad_answer_of_the_registry(self) -> None:
        command = ["make", "media-grants-njs-test"]
        result, calls = self.run_failing(command, 1, BAD_GATEWAY)
        self.assertEqual((result.returncode, calls), (0, 4), result.stderr)
        result, calls = self.run_failing(command, 1, LASTING_FAILURES[0])
        self.assertEqual((result.returncode, calls), (2, 1), result.stderr)


if __name__ == "__main__":
    unittest.main()
