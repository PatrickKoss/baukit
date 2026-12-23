import http.server
import json
import os
import re
import shutil
import signal
import subprocess
import tempfile
import threading
import time
import tomllib
import unittest
from pathlib import Path

from process_runner import run_process, start_process

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "rust-tests.sh"

FAKE_DOCKER = """#!/bin/sh
echo "$*" >> "$FAKE_LOG"
case "$1" in
  run)
    [ -z "${FAKE_DOCKER_RUN_STATUS:-}" ] || exit "$FAKE_DOCKER_RUN_STATUS"
    name=
    prev=
    for arg in "$@"; do
      if [ "$prev" = "--name" ]; then
        name=$arg
        break
      fi
      prev=$arg
    done
    echo "${name:-shared-container}" ;;
  port)
    case "$3" in
      5432/tcp) echo 127.0.0.1:55432 ;;
      6379/tcp) echo 127.0.0.1:56379 ;;
      8080/tcp) echo "127.0.0.1:${FAKE_KEYCLOAK_PORT:-58080}" ;;
      *) echo 127.0.0.1:55432 ;;
    esac ;;
  inspect) echo "${FAKE_CONTAINER_RUNNING:-true}" ;;
esac
"""

FAKE_CURL = """#!/bin/sh
echo "curl $*" >> "$FAKE_LOG"
exit "${FAKE_CURL_STATUS:-0}"
"""

FAKE_CARGO = """#!/bin/sh
case "$1 $2" in
  "nextest --version") echo "cargo-nextest ${FAKE_NEXTEST_VERSION} (abc 2026-01-01)" ;;
  "nextest run")
    echo "nextest arguments $*" >> "$FAKE_LOG"
    echo "nextest postgres=${BAUKIT_TEST_POSTGRES_SERVER_URL:-}" >> "$FAKE_LOG"
    echo "nextest redis=${BAUKIT_TEST_REDIS_URL:-}" >> "$FAKE_LOG"
    echo "nextest keycloak=${BAUKIT_TEST_KEYCLOAK_URL:-}" >> "$FAKE_LOG"
    echo "nextest keycloak-user=${BAUKIT_TEST_KEYCLOAK_ADMIN_USERNAME:-}" >> "$FAKE_LOG"
    echo "nextest keycloak-pass=${BAUKIT_TEST_KEYCLOAK_ADMIN_PASSWORD:-}" >> "$FAKE_LOG"
    echo "insta update=$INSTA_UPDATE" >> "$FAKE_LOG"
    references=$INSTA_SNAPSHOT_REFERENCES_FILE
    [ -z "${FAKE_SNAPSHOT_REFERENCE:-}" ] || echo "$FAKE_SNAPSHOT_REFERENCE" >> "$references"
    mkdir -p "$FAKE_TARGET/nextest/gate"
    echo "<testsuites/>" > "$FAKE_TARGET/nextest/gate/junit.xml"
    if [ -n "${FAKE_NEXTEST_SLEEP:-}" ]; then
      touch "$FAKE_TARGET/running"
      sleep "$FAKE_NEXTEST_SLEEP"
    fi
    exit "${FAKE_NEXTEST_STATUS:-0}" ;;
  "metadata --manifest-path")
    echo "{\\"target_directory\\": \\"$FAKE_TARGET\\", \\"packages\\": $FAKE_PACKAGES}" ;;
  "test --manifest-path") echo "doctests $*" >> "$FAKE_LOG" ;;
esac
"""

PACKAGES = [
    {"name": "baukit-ops", "features": {"default": [], "sqlx-postgres": []}},
    {"name": "baukit-jobs", "features": {"egress": [], "trace-validation": []}},
    {"name": "baukit-http", "features": {}},
    {"name": "baukit-ratelimit", "features": {}},
    {"name": "baukit-mcp", "features": {}},
    {"name": "baukit-auth", "features": {}},
]


def pinned_nextest() -> str:
    mise = (ROOT / "mise.toml").read_text(encoding="utf-8")
    match = re.search(r'^"cargo:cargo-nextest" = "([^"]+)"$', mise, re.M)
    assert match
    return match.group(1)


def seconds_until_a_test_ends(config: str, profile: str) -> int:
    limit = tomllib.loads(config)["profile"][profile]["slow-timeout"]
    return int(limit["period"].removesuffix("s")) * limit["terminate-after"]


class NextestLimitTests(unittest.TestCase):
    def test_a_hung_test_ends_but_a_test_that_pulls_its_image_does_not(self):
        fixture = (ROOT / "rust/crates/baukit-test/src/container_start.rs").read_text(
            encoding="utf-8"
        )
        pull, create = (
            int(re.search(rf"{name}: Duration = Duration::from_secs\((\d+)\)", fixture)[1])
            for name in ("IMAGE_PULL_TIMEOUT", "CONTAINER_CREATE_TIMEOUT")
        )
        template = ROOT / "templates/backend/backend/.config/nextest.toml.jinja"
        product = re.sub(r"\{%.*?%\}", "", template.read_text(encoding="utf-8"))
        configs = [
            ((ROOT / "rust/.config/nextest.toml").read_text(encoding="utf-8"), "gate"),
            ((ROOT / "cli/.config/nextest.toml").read_text(encoding="utf-8"), "gate"),
            (product, "default"),
        ]
        for config, profile in configs:
            with self.subTest(profile=profile, config=config):
                self.assertGreater(seconds_until_a_test_ends(config, profile), pull + create)


class RustTestsScriptTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.scratch = Path(directory.name)
        self.bin_directory = self.scratch / "bin"
        self.bin_directory.mkdir()
        for name, body in (
            ("docker", FAKE_DOCKER),
            ("cargo", FAKE_CARGO),
            ("curl", FAKE_CURL),
        ):
            path = self.bin_directory / name
            path.write_text(body, encoding="utf-8")
            path.chmod(0o755)
        self.log = self.scratch / "log"
        self.target = self.scratch / "target"
        self.reports = self.scratch / "reports"
        self.reports.mkdir()
        self.snapshots = self.scratch / "crate" / "tests" / "snapshots"
        self.snapshots.mkdir(parents=True)
        self.environment = {
            **os.environ,
            "PATH": f"{self.bin_directory}:{os.environ['PATH']}",
            "FAKE_LOG": str(self.log),
            "FAKE_TARGET": str(self.target),
            "FAKE_PACKAGES": json.dumps(PACKAGES),
            "FAKE_NEXTEST_VERSION": pinned_nextest(),
            "BAUKIT_GATE_TEST_REPORT_DIR": str(self.reports),
            "BAUKIT_INSTA_SNAPSHOT_ROOT": str(self.scratch / "crate"),
        }

    def run_script(self, *selection: str, **extra: str) -> subprocess.CompletedProcess:
        return run_process(
            ["sh", str(SCRIPT), *(selection or ("--workspace",))],
            env={**self.environment, **extra},
            capture_output=True,
            text=True,
        )

    def logged(self) -> list[str]:
        return self.log.read_text(encoding="utf-8").splitlines()

    def started_containers(self, lines: list[str]) -> set[str]:
        names = set()
        for line in lines:
            if line.startswith("run "):
                match = re.search(r"--name (\S+)", line)
                if match:
                    names.add(match.group(1))
        return names

    def removed_containers(self, lines: list[str]) -> set[str]:
        prefix = "rm --force --volumes "
        return {line[len(prefix) :] for line in lines if line.startswith(prefix)}

    def test_passes_the_shared_servers_and_removes_them(self):
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        lines = self.logged()
        self.assertIn(
            "nextest postgres=postgres://postgres:postgres@127.0.0.1:55432/postgres",
            lines,
        )
        self.assertIn("nextest redis=redis://127.0.0.1:56379", lines)
        self.assertIn("nextest keycloak=http://127.0.0.1:58080", lines)
        self.assertIn("nextest keycloak-user=admin", lines)
        self.assertIn("nextest keycloak-pass=baukit-test-admin", lines)
        started = self.started_containers(lines)
        self.assertEqual(len(started), 3)
        self.assertEqual(self.removed_containers(lines), started)
        self.assertTrue(any(line.startswith("doctests ") for line in lines))
        self.assertTrue((self.reports / "rust-tests.xml").is_file())

    def test_conditional_startup_skips_redis_and_keycloak_for_unrelated_packages(self):
        result = self.run_script(
            "--package",
            "baukit-http",
            "--package",
            "baukit-jobs",
            BAUKIT_TEST_REDIS_URL="redis://stale:6379",
            BAUKIT_TEST_KEYCLOAK_URL="http://stale:8080",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        lines = self.logged()
        started = self.started_containers(lines)
        self.assertEqual(len(started), 1)
        self.assertTrue(all(name.endswith("-postgres") for name in started))
        self.assertEqual(self.removed_containers(lines), started)
        self.assertIn("nextest redis=", lines)
        self.assertIn("nextest keycloak=", lines)

    def test_conditional_startup_for_redis_and_keycloak_packages(self):
        cases = [
            (("--package", "baukit-ratelimit"), {"postgres", "redis"}),
            (("--package", "baukit-mcp"), {"postgres", "keycloak"}),
            (("--package", "baukit-auth"), {"postgres", "redis", "keycloak"}),
        ]
        for selection, expected_suffixes in cases:
            with self.subTest(selection=selection):
                if self.log.exists():
                    self.log.unlink()
                result = self.run_script(*selection)
                self.assertEqual(result.returncode, 0, result.stderr)
                lines = self.logged()
                started = self.started_containers(lines)
                suffixes = {name.rsplit("-", 1)[-1] for name in started}
                self.assertEqual(suffixes, expected_suffixes)
                self.assertEqual(self.removed_containers(lines), started)

    def features_of(self, command: str) -> str:
        line = next(line for line in self.logged() if line.startswith(command))
        return re.search(r"--features (\S*)", line).group(1)

    def test_a_workspace_run_turns_on_every_feature_except_traces(self):
        self.assertEqual(self.run_script().returncode, 0)
        expected = "baukit-jobs/egress,baukit-ops/default,baukit-ops/sqlx-postgres"
        self.assertEqual(self.features_of("nextest arguments"), expected)
        self.assertEqual(self.features_of("doctests"), expected)

    def test_a_package_run_names_only_features_of_its_packages(self):
        selection = ("--package", "baukit-http", "--package", "baukit-jobs")
        self.assertEqual(self.run_script(*selection).returncode, 0)
        self.assertEqual(self.features_of("nextest arguments"), "baukit-jobs/egress")

    def test_snapshots_are_never_written_by_the_run(self):
        self.assertEqual(self.run_script().returncode, 0)
        self.assertIn("insta update=no", self.logged())

    def test_a_snapshot_no_test_read_fails_a_workspace_run(self):
        stray = self.snapshots / "stray__case.snap"
        stray.write_text("---\nsource: x\n---\nvalue\n", encoding="utf-8")
        result = self.run_script()
        self.assertEqual(result.returncode, 1)
        self.assertIn(str(stray.resolve()), result.stderr)
        lines = self.logged()
        self.assertEqual(self.removed_containers(lines), self.started_containers(lines))

    def test_a_snapshot_a_test_read_passes(self):
        read = self.snapshots / "read__case.snap"
        read.write_text("---\nsource: x\n---\nvalue\n", encoding="utf-8")
        result = self.run_script(FAKE_SNAPSHOT_REFERENCE=str(read))
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_package_run_skips_the_unreferenced_check(self):
        (self.snapshots / "other__case.snap").write_text("value\n", encoding="utf-8")
        result = self.run_script("--package", "baukit-http")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_failing_run_still_removes_the_servers_and_fails(self):
        result = self.run_script(FAKE_NEXTEST_STATUS="3")
        self.assertNotEqual(result.returncode, 0)
        lines = self.logged()
        started = self.started_containers(lines)
        self.assertEqual(len(started), 3)
        self.assertEqual(self.removed_containers(lines), started)

    def test_an_interrupted_run_removes_the_servers(self):
        process = start_process(
            ["sh", str(SCRIPT), "--workspace"],
            env={**self.environment, "FAKE_NEXTEST_SLEEP": "30"},
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        deadline = time.monotonic() + 10
        while not (self.target / "running").exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        os.killpg(process.pid, signal.SIGTERM)
        self.assertNotEqual(process.wait(timeout=10), 0)
        lines = self.logged()
        started = self.started_containers(lines)
        self.assertEqual(len(started), 3)
        self.assertEqual(self.removed_containers(lines), started)

    def test_the_reaper_keeps_all_running_servers(self):
        self.assertEqual(self.run_script().returncode, 0)
        runs = [line for line in self.logged() if line.startswith("run ")]
        self.assertEqual(len(runs), 3)
        shell = Path(os.path.realpath(shutil.which("sh"))).name
        for run in runs:
            self.assertIn(f"--label dev.baukit.test.binary={shell} ", run)

    def test_named_servers_are_removed_even_when_docker_run_fails(self):
        cases = [
            (
                "scripts/nextest-postgres.sh",
                "remove_shared_postgres",
                "start_shared_postgres",
                "lane-postgres",
            ),
            (
                "scripts/nextest-redis.sh",
                "remove_shared_redis",
                "start_shared_redis",
                "lane-redis",
            ),
            (
                "scripts/nextest-keycloak.sh",
                "remove_shared_keycloak",
                "start_shared_keycloak",
                "lane-keycloak",
            ),
        ]
        for script, remover, starter, name in cases:
            with self.subTest(script=script):
                if self.log.exists():
                    self.log.unlink()
                caller = (
                    f"set -eu; . scripts/own-session.sh; . {script}; "
                    f"trap {remover} EXIT; {starter} caller {name}"
                )
                result = run_process(
                    ["sh", "-c", caller],
                    cwd=ROOT,
                    env={**self.environment, "FAKE_DOCKER_RUN_STATUS": "125"},
                    capture_output=True,
                    text=True,
                )
                self.assertNotEqual(result.returncode, 0)
                lines = self.logged()
                self.assertIn(f"--name {name}", lines[0])
                self.assertEqual(lines[-1], f"rm --force --volumes {name}")

    def test_shared_keycloak_waits_for_well_known_endpoint(self):
        attempts = {"count": 0}
        ready_on_attempt = 2

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                attempts["count"] += 1
                if (
                    self.path == "/realms/master/.well-known/openid-configuration"
                    and attempts["count"] >= ready_on_attempt
                ):
                    self.send_response(200)
                    self.end_headers()
                    self.wfile.write(b"{}")
                else:
                    self.send_response(503)
                    self.end_headers()

            def log_message(self, format, *args):
                del format, args

        server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(server.shutdown)
        self.addCleanup(server.server_close)

        real_curl = shutil.which("curl")
        self.assertIsNotNone(real_curl)
        (self.bin_directory / "curl").unlink()
        caller = (
            "set -eu; . scripts/own-session.sh; . scripts/nextest-keycloak.sh; "
            "trap remove_shared_keycloak EXIT; "
            "shared_keycloak_ready_attempts=5; start_shared_keycloak caller test-kc; "
            'printf "%s %s %s\\n" "$BAUKIT_TEST_KEYCLOAK_URL" '
            '"$BAUKIT_TEST_KEYCLOAK_ADMIN_USERNAME" "$BAUKIT_TEST_KEYCLOAK_ADMIN_PASSWORD"'
        )
        result = run_process(
            ["sh", "-c", caller],
            cwd=ROOT,
            env={**self.environment, "FAKE_KEYCLOAK_PORT": str(port)},
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), f"http://127.0.0.1:{port} admin baukit-test-admin")
        self.assertGreaterEqual(attempts["count"], ready_on_attempt)
        self.assertEqual(self.logged()[-1], "rm --force --volumes test-kc")

    def test_a_shared_keycloak_that_exits_is_given_up_at_once(self):
        caller = ". scripts/nextest-keycloak.sh; start_shared_keycloak caller test-kc"
        result = run_process(
            ["sh", "-c", caller],
            cwd=ROOT,
            env={
                **self.environment,
                "FAKE_CURL_STATUS": "7",
                "FAKE_CONTAINER_RUNNING": "false",
            },
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("never became ready, running=false", result.stderr)
        self.assertEqual(sum(line.startswith("curl ") for line in self.logged()), 1)

    def test_a_different_nextest_version_is_refused_before_docker(self):
        result = self.run_script(FAKE_NEXTEST_VERSION="0.0.1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("needs cargo-nextest", result.stderr)
        self.assertFalse(self.log.exists())

    def test_ci_installs_the_pinned_nextest(self):
        workflow = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        self.assertIn(f"tool: cargo-nextest@{pinned_nextest()}", workflow)

    def test_the_shared_servers_use_the_fixture_images(self):
        pg_fixture = (ROOT / "rust/crates/baukit-test/src/postgres.rs").read_text(encoding="utf-8")
        pg_tag = re.search(r'POSTGRES_IMAGE_TAG: &str =\s*"([^"]+)"', pg_fixture)
        assert pg_tag
        pg_helper = (ROOT / "scripts/nextest-postgres.sh").read_text(encoding="utf-8")
        self.assertIn(f'shared_postgres_image="postgres:{pg_tag.group(1)}"', pg_helper)
        compose = (ROOT / "templates/backend/compose.yaml").read_text(encoding="utf-8")
        self.assertEqual(
            set(re.findall(r"^ +image: (postgres:.*)$", compose, re.M)),
            {f"postgres:{pg_tag.group(1)}"},
        )

        redis_fixture = (ROOT / "rust/crates/baukit-test/src/redis.rs").read_text(encoding="utf-8")
        redis_tag = re.search(r'REDIS_IMAGE_TAG: &str =\s*"([^"]+)"', redis_fixture)
        assert redis_tag
        redis_helper = (ROOT / "scripts/nextest-redis.sh").read_text(encoding="utf-8")
        self.assertIn(f'shared_redis_image="redis:{redis_tag.group(1)}"', redis_helper)

        kc_fixture = (ROOT / "rust/crates/baukit-test/src/keycloak.rs").read_text(encoding="utf-8")
        kc_image = re.search(r'KEYCLOAK_IMAGE: &str =\s*"([^"]+)"', kc_fixture)
        kc_tag = re.search(r'KEYCLOAK_TAG: &str =\s*"([^"]+)"', kc_fixture)
        assert kc_image and kc_tag
        kc_helper = (ROOT / "scripts/nextest-keycloak.sh").read_text(encoding="utf-8")
        self.assertIn(
            f'shared_keycloak_image="{kc_image.group(1)}:{kc_tag.group(1)}"',
            kc_helper,
        )


if __name__ == "__main__":
    unittest.main()
