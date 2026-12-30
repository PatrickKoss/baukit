import os
import re
import shutil
import tempfile
import unittest
from itertools import product
from pathlib import Path

import test_android_qa as qa
from process_runner import run_process

QA = qa.TEMPLATES / "scripts/qa"
HEADER = "appId: ${APP_ID}\nenv:\n  index: first\n---\n"
FAKE_MAESTRO = """#!/bin/sh
[ "$1" = check-syntax ] || exit 64
! grep -q lunchApp "$2" || { echo "Invalid Command: lunchApp"; exit 1; }
"""
BROKEN = {
    "tapOn by coordinate": (
        "- tapOn:\n    point: 50%,50%\n",
        "- tapOn:\n    id: track\n    point: '80%,50%'\n",
        "- tapOn: {id: track, point: '80%,50%'}\n",
        "- tapOn:\n    'point': 10,10\n",
        "- runFlow:\n    commands:\n      - tapOn:\n          point: 1,1\n",
    ),
    "doubleTapOn by coordinate": ("- doubleTapOn:\n    point: 1,1\n",),
    "longPressOn by coordinate": ("- longPressOn:\n    point: 1,1\n",),
    "tapOn by index": (
        "- tapOn:\n    text: Open\n    index: 1\n",
        "- tapOn:\n    below:\n      text: Title\n      index: 0\n",
    ),
    "optional steps": (
        "- tapOn:\n    id: close\n    optional: true\n",
        "- assertVisible: {text: Done, optional: true}\n",
        "- runFlow: {env: {NAME: x}, file: smoke.yaml, optional: true}\n",
    ),
    "waitForAnimationToEnd passes": (
        "- waitForAnimationToEnd\n",
        "- waitForAnimationToEnd:\n    timeout: 500\n",
    ),
    "launchApp with clearState stops the app a second time; add `stopApp: false`": (
        "- launchApp:\n    clearState: true\n- tapOn: Open\n",
        "- launchApp: {appId: test, clearState: true}\n",
        "- launchApp:\n    stopApp: true\n    clearState: true  # stopApp: false\n",
        "- runFlow:\n    commands:\n      - launchApp:\n          clearState: true\n",
        "- launchApp:\n    clearState: true\n- launchApp:\n    stopApp: false\n",
    ),
    "Invalid Command: lunchApp": ("- lunchApp\n",),
    "runFlow file": ("- runFlow: missing.yaml\n",),
}
ALLOWED = """- launchApp
- launchApp:
    stopApp: false
    clearState: true
    arguments:
      stopApp: true
- launchApp: {clearState: true, stopApp: false}
- launchApp:
    clearState: false
- tapOn: Message, optional
- tapOn: "Pick a point: any {index: 1}"
- tapOn:
    id: close  # optional: true would hide a failure
- assertVisible:
    text: Entry
    index: 1
- swipe:
    start: 50%,80%
    end: 50%,20%
- evalScript: |
    const tap = {
      optional: true
    }
- runFlow:
    file: smoke.yaml
    env:
      optional: "yes"
"""


class MaestroLintTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.mobile = Path(temporary.name)
        scripts = self.mobile / "scripts/qa"
        scripts.mkdir(parents=True)
        for name in ("maestro-lint.sh", "maestro-lint.py", "maestro-waits.py"):
            shutil.copy(QA / name, scripts)
        tools = self.mobile / "tools"
        tools.mkdir()
        (tools / "maestro").write_text(FAKE_MAESTRO)
        (tools / "maestro").chmod(0o755)
        self.environment = {**os.environ, "PATH": f"{tools}:{os.environ['PATH']}"}
        self.write("smoke.yaml", "- launchApp\n")

    def write(self, name, commands, directory=".maestro"):
        flow = self.mobile / directory / name
        flow.parent.mkdir(exist_ok=True)
        flow.write_text(HEADER + commands)

    def lint(self):
        return run_process(
            ["bash", str(self.mobile / "scripts/qa/maestro-lint.sh")],
            env=self.environment,
            capture_output=True,
            text=True,
            check=False,
        )

    def test_each_broken_flow_fails_and_is_named(self):
        for message, flows in BROKEN.items():
            for commands in flows:
                with self.subTest(commands=commands):
                    self.write("broken.yaml", commands)
                    result = self.lint()
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertIn(message, result.stderr)
                    self.assertIn(".maestro/broken.yaml", result.stderr)

    def test_allowed_steps_pass(self):
        self.write("allowed.yaml", ALLOWED)
        result = self.lint()
        self.assertEqual((result.returncode, result.stderr), (0, ""))

    def test_flows_in_sibling_directories_are_checked(self):
        self.write("helper.yaml", "- waitForAnimationToEnd\n", ".maestro-support")
        result = self.lint()
        self.assertEqual(result.returncode, 1)
        self.assertIn(".maestro-support/helper.yaml:5", result.stderr)

    def test_a_product_without_flows_fails(self):
        (self.mobile / ".maestro/smoke.yaml").unlink()
        result = self.lint()
        self.assertEqual(result.returncode, 1)
        self.assertIn("has no flows", result.stderr)

    def test_a_template_flow_that_clears_the_app_does_not_stop_it_a_second_time(self):
        launches = [
            (flow.name, launch)
            for flow in qa.TEMPLATES.parents[1].glob("**/.maestro/**/*.yaml")
            for launch in re.findall(r"^- launchApp:\n(?: {4}.*\n)+", flow.read_text(), re.M)
            if "clearState: true" in launch
        ]
        self.assertTrue(launches)
        for name, launch in launches:
            with self.subTest(flow=name):
                self.assertIn("    stopApp: false\n", launch)

    def test_the_error_check_after_a_link_finds_the_words_inside_a_longer_text(self):
        flow = (qa.TEMPLATES / ".maestro/shared/open-screen.yaml").read_text()
        [pattern] = re.findall(r"^- assertNotVisible: (.*)$", flow, re.M)
        # https://github.com/mobile-dev-inc/Maestro/blob/cli-2.14.0/maestro-orchestra/src/main/java/maestro/orchestra/Orchestra.kt#L1916
        as_maestro = re.compile(pattern, re.I | re.S | re.M)
        for text in ("Something went wrong", "Sorry.\nSomething went wrong. Try again."):
            with self.subTest(text=text):
                self.assertTrue(as_maestro.fullmatch(text))

    def test_the_template_flows_pass(self):
        templates = qa.TEMPLATES / ".maestro"
        for backend, auth_enabled in product((True, False), repeat=2):
            with self.subTest(backend=backend, auth_enabled=auth_enabled):
                for template in templates.rglob("*.yaml"):
                    flow = qa.render(template.read_text(), backend, auth_enabled=auth_enabled)
                    target = self.mobile / ".maestro" / template.relative_to(templates)
                    target.parent.mkdir(exist_ok=True)
                    target.write_text(flow)
                result = self.lint()
                self.assertEqual((result.returncode, result.stderr), (0, ""))


if __name__ == "__main__":
    unittest.main()
