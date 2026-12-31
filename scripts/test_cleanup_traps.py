"""A cleanup command that fails must not keep the temporary files of the scripts that run it."""

from __future__ import annotations

import os
import pty
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

from playwright_package import BROWSER_IMAGE, PLAYWRIGHT_ARCHIVE, write_playwright
from process_runner import run_process, start_process

ROOT = Path(__file__).resolve().parents[1]
THEME_TEST = ROOT / "templates/backend/__auth__/scripts/test-keycloak-theme-patches.sh"
FUZZ = ROOT / "scripts/schemathesis-nightly.sh"
SUITE_FEATURES = ROOT / "scripts/check-suite-features.sh"
COMMAND_FAILED = 7
CLEANUP_FAILED = 9
KEYCLOAK_VERSION_COUNT = 2
NO_OTHER_SERVICE = """'{"services": {"keycloak": {"ports": [{"target": 8080}]}}}'"""
MAIL_SERVICES = """'{"services": {
  "keycloak": {"depends_on": {"mail": {}}, "ports": [{"target": 8080}]},
  "mail": {"ports": [{"target": 8025, "published": "8025"}]}}}'"""
SIGTERM_EXIT_CODE = 128 + signal.SIGTERM
FAKE_DOCKER = f"""#!/bin/sh
case "$*" in
  *" config "*) echo {NO_OTHER_SERVICE} ;;
  *" down "*) exit {CLEANUP_FAILED} ;;
  *" up "* | *" exec "*) exit {COMMAND_FAILED} ;;
esac
"""
THEME_DOCKER = """#!/bin/sh
start_mail() {
  override=$5
  [ -n "$MAIL_PORT" ] || return 0
  ! grep -A1 '"mail":' "$override" | grep -q 'ports: !reset \\[\\]' || return 0
  mkdir "$MAIL_PORT" 2> /dev/null && return
  echo 'Bind for 0.0.0.0:8025 failed: port is already allocated' >&2
  exit 1
}
case "$1" in
  inspect) printf '[{"Mounts":[{"Destination":"/opt/keycloak/themes","RW":false}]}]\\n' ;;
  compose)
    case "$*" in
      *" config "*) echo SERVICES ;;
      *" up "*) start_mail "$@" ;;
      *" run "*)
        shift $(($# - 1))
        echo "$KEYCLOAK_BASE_URL $1" >> "${BROWSER_CALLS:-/dev/null}"
        echo "PASS $1"
        ;;
      *" port "*) printf '127.0.0.1:32001\\n' ;;
    esac
    ;;
esac
"""
THEME_DOCKER_ALONE = THEME_DOCKER.replace("SERVICES", NO_OTHER_SERVICE)
THEME_DOCKER_WITH_MAIL = THEME_DOCKER.replace("SERVICES", MAIL_SERVICES)
FAKE_CARGO = f"""#!/bin/sh
case "$1" in clean) exit {CLEANUP_FAILED} ;; esac
"""


class CleanupTrapTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name) / "repository"
        self.programs = Path(directory.name) / "bin"
        self.temporary = Path(directory.name) / "tmp"
        for path in (self.root / "scripts", self.programs, self.temporary):
            path.mkdir(parents=True)
        for helper in ("own-session.sh", "docker-retry.sh"):
            shutil.copy(ROOT / "scripts" / helper, self.root / "scripts")
        self.program(self.programs / "docker", FAKE_DOCKER)
        self.program(self.programs / "cargo", FAKE_CARGO)
        write_playwright(self.root)

    def program(self, path: Path, text: str) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        path.chmod(0o755)

    def run_script(self, shell: str, script: Path):
        copy = shutil.copy(script, self.root / "scripts")
        environment = {
            **os.environ,
            "PATH": f"{self.programs}{os.pathsep}{os.environ['PATH']}",
            "TMPDIR": str(self.temporary),
            "KEYCLOAK_ADMIN_USERNAME": "admin",
            "KEYCLOAK_ADMIN_PASSWORD": "admin",
            "KEYCLOAK_TEST_USERNAME": "test",
            "KEYCLOAK_TEST_PASSWORD": "test",
        }
        run = run_process(
            [shell, str(copy)], cwd=self.root, env=environment, capture_output=True, text=True
        )
        self.assertEqual(list(self.temporary.iterdir()), [], run.stderr)
        return run

    def test_the_keycloak_theme_test_reports_the_first_failure_and_the_stack_it_left(self) -> None:
        run = self.run_script("sh", THEME_TEST)
        self.assertEqual(run.returncode, COMMAND_FAILED, run.stderr)
        self.assertIn("was not removed", run.stderr)

    def test_the_keycloak_theme_test_runs_in_a_background_process_group_with_a_tty(self) -> None:
        copy = shutil.copy(THEME_TEST, self.root / "scripts")
        self.program(self.programs / "docker", THEME_DOCKER_ALONE)
        master_fd, slave_fd = pty.openpty()
        self.addCleanup(os.close, master_fd)
        self.addCleanup(os.close, slave_fd)
        runner = """
import os, subprocess, sys
slave_fd = int(sys.argv[1])
script = sys.argv[2]
cwd = sys.argv[3]
os.setsid()
import fcntl, termios
fcntl.ioctl(slave_fd, termios.TIOCSCTTY, 0)
proc = subprocess.Popen(
    ["sh", script],
    cwd=cwd,
    stdin=subprocess.DEVNULL,
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
    text=True,
    process_group=0,
)
out, err = proc.communicate(timeout=15)
sys.stdout.write(out)
sys.stderr.write(err)
raise SystemExit(proc.returncode)
"""
        environment = {
            **os.environ,
            "PATH": f"{self.programs}{os.pathsep}{os.environ['PATH']}",
            "TMPDIR": str(self.temporary),
            "KEYCLOAK_ADMIN_USERNAME": "admin",
            "KEYCLOAK_ADMIN_PASSWORD": "admin",
            "KEYCLOAK_TEST_USERNAME": "test",
            "KEYCLOAK_TEST_PASSWORD": "test",
        }
        run = run_process(
            [sys.executable, "-c", runner, str(slave_fd), str(copy), str(self.root)],
            env=environment,
            pass_fds=(slave_fd,),
            capture_output=True,
            text=True,
            timeout=20,
            check=False,
        )
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("PASS Keycloak 26.7.5 browser suite", run.stdout)
        self.assertIn("PASS Keycloak 26.8.4 browser suite", run.stdout)
        self.assertEqual(list(self.temporary.iterdir()), [], run.stderr)

    def test_the_keycloak_theme_test_runs_its_browser_in_the_network_of_keycloak(self) -> None:
        self.program(self.programs / "docker", THEME_DOCKER_ALONE)
        calls = self.root / "calls"
        counts = self.root / "counts"
        kept = self.root / "kept"
        (self.root / "scripts/keycloak-theme.local.browser.mjs").write_text("")
        environment = {
            "BROWSER_CALLS": str(calls),
            "BAUKIT_GATE_COUNTS": str(counts),
            "KEYCLOAK_KEEP_26_8_4_INFO": str(kept),
        }
        with mock.patch.dict(os.environ, environment):
            run = self.run_script("sh", THEME_TEST)
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(
            sorted(calls.read_text().splitlines()),
            ["http://127.0.0.1:8080 scripts/keycloak-theme.browser.mjs"] * KEYCLOAK_VERSION_COUNT
            + ["http://127.0.0.1:8080 scripts/keycloak-theme.local.browser.mjs"]
            * KEYCLOAK_VERSION_COUNT,
        )
        self.assertTrue(counts.read_text().startswith(f"checked {2 * KEYCLOAK_VERSION_COUNT} "))
        browser = Path(f"{kept}.compose.yaml").read_text().split("  keycloak-theme-browser:\n")[1]
        self.assertIn(f'    image: "{BROWSER_IMAGE}"\n', browser)
        self.assertIn('    network_mode: "service:keycloak"\n', browser)

    def test_the_keycloak_theme_test_refuses_a_playwright_with_another_checksum(self) -> None:
        self.program(self.programs / "docker", THEME_DOCKER_ALONE)
        self.program(
            self.programs / "curl",
            """#!/bin/sh
while [ "$1" != --output ]; do shift; done
echo changed > "$2"
""",
        )
        (self.root / PLAYWRIGHT_ARCHIVE).unlink()
        run = self.run_script("sh", THEME_TEST)
        self.assertEqual(run.returncode, 1, run.stderr)
        self.assertIn("does not have the SHA-256", run.stderr)

    def test_both_keycloaks_start_beside_a_service_with_a_fixed_host_port(self) -> None:
        self.program(self.programs / "docker", THEME_DOCKER_WITH_MAIL)
        kept = self.root / "kept"
        environment = {
            "MAIL_PORT": str(self.root / "port-8025"),
            "KEYCLOAK_KEEP_26_8_4_INFO": str(kept),
        }
        with mock.patch.dict(os.environ, environment):
            run = self.run_script("sh", THEME_TEST)
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn('  "mail":\n    ports: !reset []\n', Path(f"{kept}.compose.yaml").read_text())

    def test_both_keycloaks_start_with_the_administrator_of_the_caller(self) -> None:
        self.program(self.programs / "docker", THEME_DOCKER_WITH_MAIL)
        kept = self.root / "kept"
        environment = {
            "MAIL_PORT": str(self.root / "port-8025"),
            "KEYCLOAK_KEEP_26_8_4_INFO": str(kept),
        }
        with mock.patch.dict(os.environ, environment):
            run = self.run_script("sh", THEME_TEST)
        self.assertEqual(run.returncode, 0, run.stderr)
        override = Path(f"{kept}.compose.yaml").read_text()
        for setting in ("USERNAME", "PASSWORD"):
            self.assertIn(
                f'KC_BOOTSTRAP_ADMIN_{setting}: "${{KEYCLOAK_ADMIN_{setting}-}}"\n', override
            )

    def test_the_keycloak_theme_test_kills_child_process_groups_on_sigterm(self) -> None:
        copy = shutil.copy(THEME_TEST, self.root / "scripts")
        pid_file = self.root / "grandchild.pid"
        self.program(
            self.programs / "docker",
            f"""#!/bin/sh
case "$*" in
  *" config "*) echo {NO_OTHER_SERVICE} ;;
  *" up "*)
    sleep 30 &
    echo $! >> "{pid_file}"
    wait
    ;;
esac
""",
        )
        environment = {
            **os.environ,
            "PATH": f"{self.programs}{os.pathsep}{os.environ['PATH']}",
            "TMPDIR": str(self.temporary),
            "KEYCLOAK_ADMIN_USERNAME": "admin",
            "KEYCLOAK_ADMIN_PASSWORD": "admin",
            "KEYCLOAK_TEST_USERNAME": "test",
            "KEYCLOAK_TEST_PASSWORD": "test",
        }
        with start_process(
            ["sh", str(copy)],
            cwd=self.root,
            env=environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        ) as proc:
            deadline = time.monotonic() + 10
            while (
                not pid_file.exists()
                or len(pid_file.read_text().splitlines()) < KEYCLOAK_VERSION_COUNT
            ):
                self.assertLess(time.monotonic(), deadline, "children did not start")
                time.sleep(0.05)
            grandchild_pids = [
                int(line) for line in pid_file.read_text().splitlines() if line.strip()
            ]
            proc.send_signal(signal.SIGTERM)
            _, stderr = proc.communicate(timeout=15)
            self.assertEqual(proc.returncode, SIGTERM_EXIT_CODE, stderr)
        for pid in grandchild_pids:
            poll_until = time.monotonic() + 5
            while time.monotonic() < poll_until:
                stat_path = Path(f"/proc/{pid}/stat")
                try:
                    state = stat_path.read_text().rsplit(")", 1)[1].split()[0]
                except FileNotFoundError:
                    break
                if state == "Z":
                    break
                time.sleep(0.05)
            else:
                self.fail(f"grandchild process {pid} survived SIGTERM")
        self.assertEqual(list(self.temporary.iterdir()), [], stderr)

    def test_the_contract_fuzz_run_reports_the_first_failure_and_the_stack_it_left(self) -> None:
        self.program(self.root / "cli/target/debug/baukit", "#!/bin/sh\n")
        run = self.run_script("sh", FUZZ)
        self.assertEqual(run.returncode, COMMAND_FAILED, run.stderr)
        self.assertIn("was not removed", run.stderr)

    def test_the_suite_feature_check_fails_when_only_its_cleanup_fails(self) -> None:
        (self.root / "rust").mkdir()
        shutil.copy(ROOT / "rust/Cargo.lock", self.root / "rust")
        (self.root / "scripts/fixtures").symlink_to(ROOT / "scripts/fixtures")
        shutil.copy(ROOT / "scripts/cargo_target.py", self.root / "scripts")
        run = self.run_script("bash", SUITE_FEATURES)
        self.assertEqual(run.returncode, CLEANUP_FAILED, run.stderr)


if __name__ == "__main__":
    unittest.main()
