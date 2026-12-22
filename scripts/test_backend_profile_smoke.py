from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path
from subprocess import CompletedProcess
from unittest.mock import patch

from fixture_ports import FixturePorts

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
                patch.object(SMOKE, "fixture_ports", return_value=FixturePorts(8088, 9098, 8089)),
                self.assertRaisesRegex(SystemExit, "does not start with its defaults"),
            ):
                SMOKE.smoke(fixture)
        project = commands[-1][commands[-1].index("--project-name") + 1]
        self.assertTrue(project.startswith("baukit-backend-profile-"))
        self.assertEqual(commands[-1][-3:], ["down", "--volumes", "--remove-orphans"])


if __name__ == "__main__":
    unittest.main()
