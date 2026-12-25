import re
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from test_strict_gate_helpers import ROOT, gate_function

DOCKER_RETRY = ROOT / "templates/common/scripts/docker-retry.sh"
FAKE_DOCKER = """#!/bin/sh
echo "$*" >>docker-calls
[ "$1" != port ] || echo 127.0.0.1:5999
if [ "$1" = run ] && [ -s failure ]; then
  cat failure >&2
  rm failure
  exit 125
fi
"""
RESET = "read tcp 10.0.0.2:4->10.0.0.3:443: read: connection reset by peer"
MISSING = "manifest for redis:0 not found: manifest unknown"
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
        map(gate_function, ("compose_postgres_image", "test_postgres_shell", "start_test_postgres"))
    )
    + "start_test_postgres"
)


REDIS_SCRIPT = (
    "set -eu\ntest_postgres_ready_attempts=1\n"
    + "".join(
        map(gate_function, ("compose_redis_image", "test_postgres_shell", "start_test_redis"))
    )
    + "start_test_redis\n"
    + 'printf "REDIS_URL=%s\\n" "${BAUKIT_TEST_REDIS_URL:-}"\n'
)


PROFILE_FILE = "backend/target/backend-%p.profraw"
FAKE_CARGO = f"""#!/bin/sh
echo "cargo $* target=${{CARGO_TARGET_DIR:-}} profile=${{LLVM_PROFILE_FILE:-}}" >>calls
case "$*" in
  "llvm-cov show-env"*)
    case "$*" in
      *"--manifest-path backend/Cargo.toml"*) echo "export LLVM_PROFILE_FILE='{PROFILE_FILE}'" ;;
      *) [ -f Cargo.toml ] || {{ echo "error: could not find Cargo.toml" >&2; exit 101; }} ;;
    esac
    ;;
esac
"""
RUST_TESTS = (
    "set -eu\nmanifest_value() { echo 70; }\n"
    "start_test_postgres() { echo postgres >>calls; }\n"
    "start_test_redis() { echo redis >>calls; }\n"
    "use_nextest_report() { nextest_report=; nextest_config=; }\ncount() { :; }\n"
    + gate_function("step_rust_tests")
    + "step_rust_tests"
)


class StrictGateRustTestsOrderTests(unittest.TestCase):
    def calls(self, mode, target=None):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "cargo").write_text(FAKE_CARGO)
            (root / "cargo").chmod(0o755)
            result = run_process(
                ["sh", "-c", f"gate_mode={mode}\n{RUST_TESTS}"],
                cwd=root,
                capture_output=True,
                text=True,
                check=False,
                env={
                    "PATH": f"{root}:/usr/bin:/bin",
                    **({} if target is None else {"CARGO_TARGET_DIR": target}),
                },
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            return (root / "calls").read_text().splitlines()

    def test_the_test_binaries_are_built_before_the_database_starts(self):
        for mode in ("full", "affected"):
            with self.subTest(mode=mode):
                calls = self.calls(mode)
                database = calls.index("postgres")
                built = [number for number, call in enumerate(calls) if "--no-run" in call]
                runs = [
                    number
                    for number, call in enumerate(calls)
                    if "--run-ignored all" in call or call.startswith("cargo llvm-cov report")
                ]
                self.assertTrue(built)
                self.assertLess(max(built), database)
                self.assertGreater(min(runs), database)

    def test_the_coverage_run_takes_the_environment_of_the_backend_workspace(self):
        runs = [call for call in self.calls("full") if "--run-ignored all" in call]
        self.assertEqual(len(runs), 1)
        self.assertTrue(runs[0].endswith(f" profile={PROFILE_FILE}"), runs[0])

    def test_the_instrumented_build_stays_out_of_the_shared_target_directory(self):
        for given, expected in (
            (None, "/backend/target/llvm-cov-target"),
            ("/t", "/t/llvm-cov-target"),
        ):
            builds = [call for call in self.calls("full", given) if "nextest run" in call]
            self.assertEqual(len(builds), 2)
            for build in builds:
                [target] = re.findall(r"target=(\S*)", build)
                self.assertTrue(target.startswith("/") and target.endswith(expected), build)

    def test_an_affected_run_shares_the_target_directory(self):
        builds = [call for call in self.calls("affected") if "nextest run" in call]
        self.assertTrue(builds and all(" target= " in call for call in builds), builds)


def add_docker(root, failure=""):
    (root / "docker").write_text(FAKE_DOCKER)
    (root / "docker").chmod(0o755)
    (root / "failure").write_text(failure)
    (root / "scripts").mkdir(exist_ok=True)
    shutil.copy(DOCKER_RETRY, root / "scripts")


class StrictGatePostgresTests(unittest.TestCase):
    def start(self, compose, script=SCRIPT, failure=""):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        (root / "compose.yaml").write_text(compose)
        add_docker(root, failure)
        result = run_process(
            ["sh", "-c", script],
            cwd=root,
            capture_output=True,
            text=True,
            check=False,
            env={"PATH": f"{root}:/usr/bin:/bin", "DOCKER_RETRY_DELAY_SECONDS": "0"},
        )
        calls = root / "docker-calls"
        return result, calls.read_text() if calls.exists() else ""

    def test_the_server_runs_the_database_image_of_the_product(self):
        result, calls = self.start(COMPOSE)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(" registry.example/vector:18 -c max_connections=2000 ", calls)

    def test_a_server_starts_after_a_reset_connection_but_not_without_its_image(self):
        compose = COMPOSE + "  redis:\n    image: redis:8\n"
        for name, script in (("postgres", SCRIPT), ("redis", REDIS_SCRIPT)):
            for failure, status, runs in ((RESET, 0, 2), (MISSING, 125, 1)):
                with self.subTest(server=name, failure=failure):
                    result, calls = self.start(compose, script, failure)
                    started = [call for call in calls.splitlines() if call.startswith("run ")]
                    self.assertEqual(
                        (result.returncode, len(started)), (status, runs), result.stderr
                    )

    def test_a_compose_file_without_the_image_stops_the_gate(self):
        result, calls = self.start("services:\n  redis:\n    image: redis:8\n")
        self.assertEqual(result.returncode, 1)
        self.assertIn("no image for its postgres service", result.stderr)
        self.assertEqual(calls, "")

    def test_shared_redis_starts_only_when_compose_names_redis(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            add_docker(root)
            (root / "compose.yaml").write_text(COMPOSE)
            skipped = run_process(
                ["sh", "-c", REDIS_SCRIPT],
                cwd=root,
                capture_output=True,
                text=True,
                check=False,
                env={"PATH": f"{root}:/usr/bin:/bin"},
            )
            self.assertEqual(skipped.returncode, 0, skipped.stderr)
            self.assertIn("REDIS_URL=\n", skipped.stdout)
            self.assertFalse((root / "docker-calls").exists())

            (root / "compose.yaml").write_text("services:\n  redis:\n    image: redis:8\n")
            started = run_process(
                ["sh", "-c", REDIS_SCRIPT],
                cwd=root,
                capture_output=True,
                text=True,
                check=False,
                env={"PATH": f"{root}:/usr/bin:/bin"},
            )
            self.assertEqual(started.returncode, 0, started.stderr)
            self.assertIn("REDIS_URL=redis://127.0.0.1:5999\n", started.stdout)
            self.assertIn(
                " redis:8 redis-server --save  --appendonly no",
                (root / "docker-calls").read_text(),
            )


if __name__ == "__main__":
    unittest.main()
