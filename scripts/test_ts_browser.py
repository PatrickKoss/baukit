"""Unit tests for scripts/ts-browser.sh parallel browser suite runner."""

from __future__ import annotations

import json
import os
import shutil
import signal
import tempfile
import time
import unittest
from pathlib import Path

from process_runner import run_process, start_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/ts-browser.sh"
JUNIT_TEMPLATE = """<?xml version="1.0" encoding="UTF-8"?>
<testsuites tests="2">
  <testsuite name="{suite}" tests="2">
    <testcase name="case-1"/>
    <testcase name="case-2"/>
  </testsuite>
</testsuites>
"""

FAKE_PLAYWRIGHT = """
const path = require('node:path');
const base = process.env.PLAYWRIGHT_BROWSERS_PATH;
module.exports = {
  chromium: { executablePath: () => path.join(base, 'chromium-1259', 'chrome-linux64', 'chrome') },
  webkit: { executablePath: () => path.join(base, 'webkit-2405', 'pw_run.sh') },
};
"""

FAKE_LOOPBACK = """#!/usr/bin/env bash
set -euo pipefail
exec "$@"
"""


def packages_with_browser_tests() -> list[str]:
    manifests = (ROOT / "typescript/packages").glob("*/package.json")
    return sorted(
        manifest.parent.name
        for manifest in manifests
        if "test:browser" in json.loads(manifest.read_text(encoding="utf-8")).get("scripts", {})
    )


class TsBrowserScriptTest(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name) / "repo"
        self.bin_dir = Path(temporary.name) / "bin"
        self.browsers_dir = Path(temporary.name) / "browsers"
        self.log_dir = Path(temporary.name) / "logs"
        self.tmp_dir = Path(temporary.name) / "tmp"
        for path in (
            self.root / "scripts",
            self.root / "typescript/packages/data-contracts-dexie/node_modules/playwright",
            self.root / "templates/common/__strict__/scripts",
            self.root / "templates/common/scripts",
            self.bin_dir,
            self.browsers_dir,
            self.log_dir,
            self.tmp_dir,
        ):
            path.mkdir(parents=True, exist_ok=True)
        shutil.copy(SCRIPT, self.root / "scripts/ts-browser.sh")
        (self.root / "scripts/ts-browser.sh").chmod(0o755)
        shutil.copy(ROOT / "scripts/playwright-browsers.sh", self.root / "scripts")
        self._write_executable(self.root / "scripts/with-loopback-network.sh", FAKE_LOOPBACK)
        (self.root / "typescript/packages/data-contracts-dexie/package.json").write_text(
            '{"name":"@baukit/data-contracts-dexie"}\n', encoding="utf-8"
        )
        (
            self.root / "typescript/packages/data-contracts-dexie/node_modules/playwright/index.js"
        ).write_text(FAKE_PLAYWRIGHT, encoding="utf-8")
        shutil.copy(
            ROOT / "templates/common/__strict__/scripts/gate_counts.py",
            self.root / "templates/common/__strict__/scripts/gate_counts.py",
        )
        shutil.copy(
            ROOT / "templates/common/scripts/process_runner.py",
            self.root / "templates/common/scripts/process_runner.py",
        )

    def _write_executable(self, path: Path, text: str) -> None:
        path.write_text(text, encoding="utf-8")
        path.chmod(0o755)

    def _create_fake_browsers(self) -> None:
        for rel in (
            "chromium-1259/chrome-linux64/chrome",
            "chromium_headless_shell-1259/chrome-linux64/headless_shell",
            "webkit-2405/pw_run.sh",
        ):
            target = self.browsers_dir / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text("stub", encoding="utf-8")

    def _env(self, **extra: str) -> dict[str, str]:
        env = {
            **os.environ,
            "PATH": f"{self.bin_dir}{os.pathsep}{os.environ['PATH']}",
            "PLAYWRIGHT_BROWSERS_PATH": str(self.browsers_dir),
            "TMPDIR": str(self.tmp_dir),
        }
        for gate_setting in ("BAUKIT_GATE_COUNTS", "BAUKIT_GATE_WORKERS"):
            env.pop(gate_setting, None)
        env.update(extra)
        return env

    def test_runs_three_suites_in_parallel_skips_install_when_present_and_reports_counts(
        self,
    ) -> None:
        self._create_fake_browsers()
        install_marker = self.root / "install-called"
        barrier_dir = self.root / "barrier"
        barrier_dir.mkdir()
        self._write_executable(
            self.bin_dir / "corepack",
            f"""#!/usr/bin/env bash
set -euo pipefail
if [[ "$*" == *"playwright install"* ]]; then
    touch "{install_marker}"
    exit 0
fi
suite=""
report=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --filter) suite="${{2#@baukit/}}"; shift 2 ;;
        --outputFile.junit=*) report="${{1#--outputFile.junit=}}"; shift ;;
        *) shift ;;
    esac
done
touch "{barrier_dir}/$suite"
deadline=$((SECONDS + 10))
while [[ $(ls -1 "{barrier_dir}" | wc -l) -lt 3 ]]; do
    if (( SECONDS >= deadline )); then
        echo "timed out waiting for parallel suites" >&2
        exit 1
    fi
    sleep 0.05
done
cat >"$report" <<EOF
{JUNIT_TEMPLATE.format(suite="$suite")}
EOF
echo "ran $suite"
""",
        )
        counts_file = self.log_dir / "counts-out"
        result = run_process(
            ["bash", str(self.root / "scripts/ts-browser.sh"), "--log-dir", str(self.log_dir)],
            cwd=self.root,
            env=self._env(
                BAUKIT_GATE_COUNTS=str(counts_file),
                BAUKIT_TS_BROWSER_MAX_SUITES="3",
            ),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse(install_marker.exists(), "playwright install should be skipped")
        for suite in packages_with_browser_tests():
            self.assertTrue((self.log_dir / "counts" / f"ts-browser-{suite}.xml").is_file())
            self.assertIn(f"ran {suite}", result.stdout)
        self.assertEqual(
            counts_file.read_text(encoding="utf-8").strip(),
            f"checked {2 * len(packages_with_browser_tests())} tests",
        )
        self.assertEqual(list(self.tmp_dir.iterdir()), [])

    def test_installs_browsers_when_missing_and_propagates_suite_failure(self) -> None:
        install_marker = self.root / "install-called"
        self._write_executable(
            self.bin_dir / "corepack",
            f"""#!/usr/bin/env bash
set -euo pipefail
if [[ "$*" == *"playwright install"* ]]; then
    touch "{install_marker}"
    exit 0
fi
suite=""
report=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --filter) suite="${{2#@baukit/}}"; shift 2 ;;
        --outputFile.junit=*) report="${{1#--outputFile.junit=}}"; shift ;;
        *) shift ;;
    esac
done
if [[ "$suite" == "navigation" ]]; then
    echo "navigation boom" >&2
    exit 17
fi
cat >"$report" <<EOF
{JUNIT_TEMPLATE.format(suite="$suite")}
EOF
""",
        )
        result = run_process(
            ["bash", str(self.root / "scripts/ts-browser.sh"), "--log-dir", str(self.log_dir)],
            cwd=self.root,
            env=self._env(),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 17, result.stdout + result.stderr)
        self.assertTrue(install_marker.exists(), "playwright install should run when missing")
        self.assertIn("navigation boom", result.stdout)
        self.assertEqual(list(self.tmp_dir.iterdir()), [])

    def test_sigterm_terminates_child_suites_and_cleans_tempdir(self) -> None:
        self._create_fake_browsers()
        pid_file = self.root / "child.pid"
        self._write_executable(
            self.bin_dir / "corepack",
            f"""#!/usr/bin/env bash
set -euo pipefail
echo "$$" >> "{pid_file}"
exec sleep 60
""",
        )
        with start_process(
            [
                "bash",
                str(self.root / "scripts/ts-browser.sh"),
                "--log-dir",
                str(self.log_dir),
                "csp",
            ],
            cwd=self.root,
            env=self._env(),
        ) as proc:
            deadline = time.monotonic() + 10
            while not pid_file.exists() or not pid_file.read_text(encoding="utf-8").strip():
                self.assertLess(time.monotonic(), deadline, "child did not start")
                time.sleep(0.05)
            child_pid = int(pid_file.read_text(encoding="utf-8").splitlines()[0])
            proc.send_signal(signal.SIGTERM)
            self.assertEqual(proc.wait(10), 128 + signal.SIGTERM)
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            try:
                os.kill(child_pid, 0)
            except ProcessLookupError:
                break
            time.sleep(0.05)
        else:
            self.fail(f"child process {child_pid} survived SIGTERM")
        self.assertEqual(list(self.tmp_dir.iterdir()), [])

    def test_bounds_concurrency_to_two_by_default_and_honors_gate_workers(self) -> None:
        self._create_fake_browsers()
        active_dir = self.root / "active"
        active_dir.mkdir()
        max_file = self.root / "max-active"
        self._write_executable(
            self.bin_dir / "corepack",
            f"""#!/usr/bin/env bash
set -euo pipefail
suite=""
report=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --filter) suite="${{2#@baukit/}}"; shift 2 ;;
        --outputFile.junit=*) report="${{1#--outputFile.junit=}}"; shift ;;
        *) shift ;;
    esac
done
touch "{active_dir}/$suite"
count=$(ls -1 "{active_dir}" | wc -l)
echo "$count" >> "{max_file}"
sleep 0.2
rm -f "{active_dir}/$suite"
cat >"$report" <<EOF
{JUNIT_TEMPLATE.format(suite="$suite")}
EOF
""",
        )
        result = run_process(
            ["bash", str(self.root / "scripts/ts-browser.sh"), "--log-dir", str(self.log_dir)],
            cwd=self.root,
            env=self._env(BAUKIT_GATE_WORKERS="8"),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        counts = [int(line) for line in max_file.read_text(encoding="utf-8").splitlines()]
        self.assertLessEqual(max(counts), 2)

        max_file.unlink()
        result_one = run_process(
            ["bash", str(self.root / "scripts/ts-browser.sh"), "--log-dir", str(self.log_dir)],
            cwd=self.root,
            env=self._env(BAUKIT_GATE_WORKERS="1"),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result_one.returncode, 0, result_one.stdout + result_one.stderr)
        counts_one = [int(line) for line in max_file.read_text(encoding="utf-8").splitlines()]
        self.assertEqual(max(counts_one), 1)


if __name__ == "__main__":
    unittest.main()
