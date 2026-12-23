import shutil
import sys
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from test_gate_template import TEMPLATES

STRICT_SCRIPTS = TEMPLATES / "__strict__/scripts"
SCRIPTS = (
    *sorted(STRICT_SCRIPTS.glob("gate*.py")),
    STRICT_SCRIPTS / "test-inventory.py",
    TEMPLATES / "scripts/process_runner.py",
    TEMPLATES / "scripts/step_count.py",
)


class GateTemplateTests(unittest.TestCase):
    def assert_suite_passes(self, suite: str, timeout: int = 120) -> None:
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / f"{suite}.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=timeout,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)

    def test_every_gate_suite_runs_here(self):
        suites = {
            path.name.removesuffix(".test.py") for path in STRICT_SCRIPTS.glob("gate*.test.py")
        }
        run_here = {
            name.removeprefix("test_template_").removesuffix("_suite_passes")
            for name in dir(self)
            if name.startswith("test_template_")
        }
        self.assertEqual(run_here, suites)

    def test_template_gate_suite_passes(self):
        self.assert_suite_passes("gate")

    def test_template_gate_admission_suite_passes(self):
        self.assert_suite_passes("gate_admission")

    def test_template_gate_compiler_suite_passes(self):
        self.assert_suite_passes("gate_compiler")

    def test_template_gate_counts_suite_passes(self):
        self.assert_suite_passes("gate_counts")

    def test_template_gate_disk_suite_passes(self):
        self.assert_suite_passes("gate_disk")

    def test_template_gate_host_suite_passes(self):
        self.assert_suite_passes("gate_host")

    def test_template_gate_images_suite_passes(self):
        self.assert_suite_passes("gate_images")

    def test_template_gate_keeper_suite_passes(self):
        self.assert_suite_passes("gate_keeper")

    def test_template_gate_locks_suite_passes(self):
        self.assert_suite_passes("gate_locks")

    def test_template_gate_main_branch_suite_passes(self):
        self.assert_suite_passes("gate_main_branch")

    def test_template_gate_readers_suite_passes(self):
        self.assert_suite_passes("gate_readers")

    def test_template_gate_remote_suite_passes(self):
        self.assert_suite_passes("gate_remote", timeout=300)

    def test_template_gate_results_suite_passes(self):
        self.assert_suite_passes("gate_results")

    def test_template_gate_sched_suite_passes(self):
        self.assert_suite_passes("gate_sched")

    def test_template_gate_timing_suite_passes(self):
        self.assert_suite_passes("gate_timing")


if __name__ == "__main__":
    unittest.main()
