"""A gate step sees no display, as headless Chromium draws no frame on a stalled one."""

import importlib
import re
import sys
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from test_strict_gate_helpers import GATE, ROOT

CI_GATE = ROOT / "scripts/ci-gate.sh"
DISPLAYS = {"DISPLAY": ":0", "WAYLAND_DISPLAY": "wayland-0"}
PRINT_DISPLAYS = 'echo "${DISPLAY-unset} ${WAYLAND_DISPLAY-unset}"'
KEPT = ":0 wayland-0\n"
REMOVED = "unset unset\n"

sys.path.insert(0, str(GATE.parent))
gate_results = importlib.import_module("gate_results")


def run_sh(script, *args, program="sh", cwd=ROOT):
    result = run_process(
        [program, "-c", script, "test", *args],
        cwd=cwd,
        env={"PATH": "/usr/bin:/bin", "HOME": "/nonexistent", **DISPLAYS},
        capture_output=True,
        text=True,
        check=True,
    )
    return result.stdout


def step_output(gate, step):
    match = re.search(r"^run_counted_step\(\) \{\n.*?^\}\n", gate.read_text(), re.M | re.S)
    assert match, f"run_counted_step is missing from {gate}"
    body = f"step_{step.replace('-', '_')}() {{ {PRINT_DISPLAYS}; }}\n"
    with tempfile.TemporaryDirectory() as directory:
        script = "set -eu\ngate_log_dir=$PWD/log\ncount() { :; }\n" + match.group(0) + body
        return run_sh(script + 'run_counted_step "$1"\n', step, cwd=Path(directory))


class StepDisplayTests(unittest.TestCase):
    def test_a_step_with_a_browser_sees_no_display(self):
        for gate, steps in (
            (CI_GATE, ("ts-browser", "keycloak-browser", "fixture-1", "trace-e2e", "ui-explore")),
            (GATE, ("playwright", "webkit-repeats", "full-stack-e2e", "web-test")),
        ):
            for step in steps:
                with self.subTest(gate=gate.name, step=step):
                    self.assertEqual(step_output(gate, step), REMOVED)

    def test_an_android_step_keeps_the_display(self):
        for gate, steps in (
            (CI_GATE, ("native-android", "expo-device", "apk-bundle")),
            (GATE, ("android-build", "android-boot", "android-e2e", "android-stop")),
        ):
            for step in steps:
                with self.subTest(gate=gate.name, step=step):
                    self.assertEqual(step_output(gate, step), KEPT)

    def test_the_scripts_that_start_playwright_by_hand_remove_the_display(self):
        self.assertEqual(
            run_sh(f". scripts/playwright-browsers.sh; {PRINT_DISPLAYS}", program="bash"), REMOVED
        )
        for name in ("keycloak-browser.sh", "trace-e2e.sh"):
            with self.subTest(script=name):
                text = (ROOT / "scripts" / name).read_text()
                self.assertRegex(text, r"(?m)^unset DISPLAY WAYLAND_DISPLAY$")

    def test_the_display_is_no_part_of_the_cache_key(self):
        settings = {"BAUKIT_GATE_MODE": "full", "BAUKIT_SOME_SETTING": "1"}
        self.assertEqual(
            gate_results.run_context({**settings, **DISPLAYS}), gate_results.run_context(settings)
        )


if __name__ == "__main__":
    unittest.main()
