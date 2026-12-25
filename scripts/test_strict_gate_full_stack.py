import json
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from test_strict_gate_helpers import PROCESS_RUNNER, ROOT, gate_function

GATE_COUNTS = ROOT / "templates/common/__strict__/scripts/gate_counts.py"
FUNCTIONS = (
    "count",
    "counted",
    "run_counted_step",
    "use_playwright_report",
    "step_full_stack_e2e",
)
REPORT = json.dumps({"stats": {"expected": 5, "skipped": 1, "unexpected": 0, "flaky": 1}})
PLAYWRIGHT = f"echo '{REPORT}' > \"$PLAYWRIGHT_JSON_OUTPUT_FILE\"\n"
OWN_COUNT = 'echo "checked 9 stack flows" >> "$BAUKIT_GATE_COUNTS"\n'


def one_line_function(name):
    source = (ROOT / "templates/common/__strict__/scripts/quality-gate.sh").read_text()
    return next(f"{line}\n" for line in source.splitlines() if line.startswith(f"{name}() {{"))


class FullStackStepTests(unittest.TestCase):
    def run_step(self, stack_script):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "scripts").mkdir()
            shutil.copy(GATE_COUNTS, root / "scripts")
            shutil.copy(PROCESS_RUNNER, root / "scripts")
            (root / "scripts/full-stack-e2e.sh").write_text(stack_script)
            (root / "baukit.toml").write_text("")
            functions = [
                one_line_function(name) if name.startswith("count") else gate_function(name)
                for name in FUNCTIONS
            ]
            script = "set -eu\ngate_log_dir=$PWD/log\n" + "".join(functions)
            return run_process(
                ["sh", "-c", script + "run_counted_step full-stack-e2e\n"],
                cwd=root,
                capture_output=True,
                text=True,
                check=False,
                env={"PATH": "/usr/bin:/bin", "PYTHONDONTWRITEBYTECODE": "1"},
            )

    def test_the_step_counts_the_tests_of_the_playwright_report(self):
        result = self.run_step(PLAYWRIGHT)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("full-stack-e2e checked 6, skipped 1", result.stdout)

    def test_a_count_of_the_script_wins_over_the_report(self):
        result = self.run_step(PLAYWRIGHT + OWN_COUNT)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("full-stack-e2e checked 9, skipped 0", result.stdout)

    def test_a_script_that_reports_nothing_fails(self):
        result = self.run_step("true\n")
        self.assertEqual(result.returncode, 1)
        self.assertIn("full-stack-e2e reported no count", result.stderr)


if __name__ == "__main__":
    unittest.main()
