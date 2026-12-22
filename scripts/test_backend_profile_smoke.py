from __future__ import annotations

import importlib.util
import json
import os
import signal
import sys
import tempfile
import time
import unittest
from pathlib import Path
from subprocess import CompletedProcess
from unittest.mock import patch

from fixture_ports import FixturePorts
from process_runner import start_process

SCRIPT = Path(__file__).with_name("backend-profile-smoke.py")
SPEC = importlib.util.spec_from_file_location("backend_profile_smoke", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
SMOKE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SMOKE)


class BackendProfileSmokeTest(unittest.TestCase):
    def test_the_override_leaves_the_settings_of_the_product_alone(self) -> None:
        override = SMOKE.override_yaml({"backend": "sha256:a", "backend-migrate": "sha256:b"}, 8088)
        self.assertIn("127.0.0.1::8088", override)
        self.assertNotIn("environment", override)

    def test_every_container_carries_the_labels_of_the_reaper(self) -> None:
        override = SMOKE.override_yaml({"backend": "sha256:a", "backend-migrate": "sha256:b"}, 8088)
        self.assertEqual(
            override.count(f'"dev.baukit.test.pid": "{os.getpid()}"'), len(SMOKE.STACK_SERVICES)
        )

    def test_an_api_that_refuses_its_defaults_fails_and_leaves_no_stack(self) -> None:
        commands = []

        def run(command: list[str], **_options: object) -> CompletedProcess:
            commands.append(command)
            return CompletedProcess(command, int("up" in command), "sha256:a\n", "")

        with tempfile.TemporaryDirectory() as directory:
            fixture = Path(directory)
            (fixture / "keycloak").mkdir()
            (fixture / "keycloak/realm.json").write_text('{"realm": "demo"}')
            with (
                patch.object(SMOKE, "run_process", side_effect=run),
                patch.object(SMOKE, "handle_stop_signals"),
                patch.object(SMOKE, "fixture_ports", return_value=FixturePorts(8088, 9098, 8089)),
                self.assertRaisesRegex(SystemExit, "does not start with its defaults"),
            ):
                SMOKE.smoke(fixture)
        project = commands[-1][commands[-1].index("--project-name") + 1]
        self.assertTrue(project.startswith("baukit-backend-profile-"))
        self.assertIn("down", commands[-1])


FAKE_DOCKER = """#!/usr/bin/env bash
case " $* " in
    *" image inspect "*) echo sha256:a ;;
    *" config "*) cat "$STATE/config.json" ;;
    *" up "*) touch "$STATE/up"; exec sleep 60 ;;
    *" down "*)
        echo "down $*" >>"$STATE/downs"
        for line in {1..5}; do echo "Container $line Removing"; sleep 0.1; done
        rm "$STATE/up" ;;
esac
"""


class StoppedSmokeTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.state = Path(directory.name)
        (self.state / "keycloak").mkdir()
        (self.state / "keycloak/realm.json").write_text('{"realm": "demo"}')
        environment = {"APP__HTTP__PORT": "8080", "APP__OPS__PORT": "9090"}
        ports = [{"target": port, "published": str(port)} for port in (8080, 9090)]
        services = {"trace-api": {"environment": environment}, "trace-net": {"ports": ports}}
        (self.state / "config.json").write_text(json.dumps({"services": services}))
        docker = self.state / "docker"
        docker.write_text(FAKE_DOCKER)
        docker.chmod(0o755)

    def wait_for(self, name: str) -> None:
        deadline = time.monotonic() + 20
        while not (self.state / name).exists():
            self.assertLess(time.monotonic(), deadline, f"no {name}")
            time.sleep(0.02)

    def test_a_stop_without_a_reader_removes_the_stack(self) -> None:
        for signum in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            with self.subTest(signal=signum):
                (self.state / "downs").unlink(missing_ok=True)
                reader, writer = os.pipe()
                process = start_process(
                    [sys.executable, str(SCRIPT), str(self.state)],
                    env={
                        **os.environ,
                        "PATH": f"{self.state}:{os.environ['PATH']}",
                        "STATE": str(self.state),
                    },
                    stdout=writer,
                    stderr=writer,
                )
                os.close(writer)
                self.wait_for("up")
                os.close(reader)
                process.send_signal(signum)
                self.wait_for("downs")
                process.send_signal(signal.SIGTERM)
                self.assertEqual(process.wait(timeout=20), 128 + signum)
                self.assertFalse((self.state / "up").exists())

    def test_an_interrupted_removal_starts_again(self) -> None:
        results = [CompletedProcess([], 130, "canceled", ""), CompletedProcess([], 0, "", "")]
        with patch.object(SMOKE, "run_process", side_effect=results) as run:
            SMOKE.Stack(self.state, self.state / "override.yaml").remove()
        self.assertEqual(run.call_count, 2)


if __name__ == "__main__":
    unittest.main()
