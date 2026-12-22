"""A stopped Keycloak conformance run removes its container."""

import os
import shutil
import signal
import tempfile
import time
import unittest
from pathlib import Path

from process_runner import start_process

PACKAGE = Path(__file__).resolve().parents[1] / "typescript/packages/auth-node"
WAIT_SECONDS = 20
DOCKER = """#!/bin/sh
echo "$*" >> "$DOCKER_CALLS"
[ "$1" != port ] || exec sleep 60
"""
STUBS = {
    "package.json": '{"type": "module"}',
    "dist/index.js": "export class DeviceFlowClient {}",
    "dist/keycloak-testing.js": "export const keycloakStack = null, signInWithKeycloak = null;",
    "node_modules/@playwright/test/package.json": '{"type": "module", "exports": "./index.js"}',
    "node_modules/@playwright/test/index.js": "export const chromium = null;",
}


class StoppedRunTest(unittest.TestCase):
    def test_a_stop_removes_the_container(self) -> None:
        for stop in (signal.SIGINT, signal.SIGTERM):
            with self.subTest(stop.name), tempfile.TemporaryDirectory() as directory:
                self.stop(Path(directory), stop)

    def stop(self, root: Path, stop: signal.Signals) -> None:
        for name, text in STUBS.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text)
        script = root / "scripts/keycloak-conformance.mjs"
        script.parent.mkdir()
        shutil.copy(PACKAGE / "scripts/keycloak-conformance.mjs", script)
        temporary = root / "tmp"
        temporary.mkdir()
        docker = root / "bin/docker"
        docker.parent.mkdir()
        docker.write_text(DOCKER)
        docker.chmod(0o755)
        calls = root / "calls"
        calls.touch()
        environment = {
            **os.environ,
            "PATH": f"{docker.parent}{os.pathsep}{os.environ['PATH']}",
            "DOCKER_CALLS": str(calls),
            "TMPDIR": str(temporary),
        }
        with start_process(["node", str(script)], env=environment) as process:
            gives_up = time.monotonic() + WAIT_SECONDS
            while "port " not in calls.read_text():
                self.assertLess(time.monotonic(), gives_up, "the container did not start")
                time.sleep(0.05)
            process.send_signal(stop)
            self.assertEqual(process.wait(WAIT_SECONDS), 128 + stop)
        self.assertRegex(
            calls.read_text().splitlines()[-1],
            rf"^rm --force baukit-auth-node-keycloak-{process.pid}-[0-9a-f]{{8}}$",
        )
        self.assertEqual(list(temporary.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
