import json
import os
import re
import shutil
import signal
import subprocess
import tempfile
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
    echo shared-postgres ;;
  port) echo 127.0.0.1:55432 ;;
esac
"""

FAKE_CARGO = """#!/bin/sh
case "$1 $2" in
  "nextest --version") echo "cargo-nextest ${FAKE_NEXTEST_VERSION} (abc 2026-01-01)" ;;
  "nextest run")
    echo "nextest arguments $*" >> "$FAKE_LOG"
    echo "nextest $BAUKIT_TEST_POSTGRES_SERVER_URL" >> "$FAKE_LOG"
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
        bin_directory = self.scratch / "bin"
        bin_directory.mkdir()
        for name, body in (("docker", FAKE_DOCKER), ("cargo", FAKE_CARGO)):
            path = bin_directory / name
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
            "PATH": f"{bin_directory}:{os.environ['PATH']}",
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

    def test_passes_the_shared_server_and_removes_it(self):
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        lines = self.logged()
        self.assertIn("nextest postgres://postgres:postgres@127.0.0.1:55432/postgres", lines)
        self.assertEqual(lines[-1], "rm --force --volumes shared-postgres")
        self.assertTrue(any(line.startswith("doctests ") for line in lines))
        self.assertTrue((self.reports / "rust-tests.xml").is_file())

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
        self.assertEqual(self.logged()[-1], "rm --force --volumes shared-postgres")

    def test_a_snapshot_a_test_read_passes(self):
        read = self.snapshots / "read__case.snap"
        read.write_text("---\nsource: x\n---\nvalue\n", encoding="utf-8")
        result = self.run_script(FAKE_SNAPSHOT_REFERENCE=str(read))
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_package_run_skips_the_unreferenced_check(self):
        (self.snapshots / "other__case.snap").write_text("value\n", encoding="utf-8")
        result = self.run_script("--package", "baukit-http")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_failing_run_still_removes_the_server_and_fails(self):
        result = self.run_script(FAKE_NEXTEST_STATUS="3")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.logged()[-1], "rm --force --volumes shared-postgres")

    def test_an_interrupted_run_removes_the_server(self):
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
        self.assertEqual(self.logged()[-1], "rm --force --volumes shared-postgres")

    def test_the_reaper_keeps_a_running_server(self):
        self.assertEqual(self.run_script().returncode, 0)
        run = next(line for line in self.logged() if line.startswith("run "))
        shell = Path(os.path.realpath(shutil.which("sh"))).name
        self.assertIn(f"--label dev.baukit.test.binary={shell} ", run)

    def test_a_named_server_is_removed_even_when_docker_run_fails(self):
        caller = (
            "set -eu; . scripts/nextest-postgres.sh; trap remove_shared_postgres EXIT; "
            "start_shared_postgres caller lane-postgres"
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
        self.assertIn("--name lane-postgres", lines[0])
        self.assertEqual(lines[-1], "rm --force --volumes lane-postgres")

    def test_a_different_nextest_version_is_refused_before_docker(self):
        result = self.run_script(FAKE_NEXTEST_VERSION="0.0.1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("needs cargo-nextest", result.stderr)
        self.assertFalse(self.log.exists())

    def test_ci_installs_the_pinned_nextest(self):
        workflow = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        self.assertIn(f"tool: cargo-nextest@{pinned_nextest()}", workflow)

    def test_the_shared_server_uses_the_fixture_image(self):
        fixture = (ROOT / "rust/crates/baukit-test/src/postgres.rs").read_text(encoding="utf-8")
        tag = re.search(r'POSTGRES_IMAGE_TAG: &str =\s*"([^"]+)"', fixture)
        assert tag
        helper = ROOT / "scripts" / "nextest-postgres.sh"
        self.assertIn(
            f'shared_postgres_image="postgres:{tag.group(1)}"',
            helper.read_text(encoding="utf-8"),
        )
        compose = (ROOT / "templates/backend/compose.yaml").read_text(encoding="utf-8")
        self.assertEqual(
            set(re.findall(r"^ +image: (postgres:.*)$", compose, re.M)),
            {f"postgres:{tag.group(1)}"},
        )


if __name__ == "__main__":
    unittest.main()
