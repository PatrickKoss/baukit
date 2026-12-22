import shutil
import sys
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from test_gate_template import TEMPLATES

SCRIPTS = (
    TEMPLATES / "__strict__/scripts/gate.py",
    TEMPLATES / "__strict__/scripts/gate.test.py",
    TEMPLATES / "__strict__/scripts/gate_admission.py",
    TEMPLATES / "__strict__/scripts/gate_admission.test.py",
    TEMPLATES / "__strict__/scripts/gate_compiler.py",
    TEMPLATES / "__strict__/scripts/gate_compiler.test.py",
    TEMPLATES / "__strict__/scripts/gate_counts.py",
    TEMPLATES / "__strict__/scripts/gate_counts.test.py",
    TEMPLATES / "__strict__/scripts/gate_disk.py",
    TEMPLATES / "__strict__/scripts/gate_disk.test.py",
    TEMPLATES / "__strict__/scripts/gate_host.py",
    TEMPLATES / "__strict__/scripts/gate_host.test.py",
    TEMPLATES / "__strict__/scripts/gate_keeper.py",
    TEMPLATES / "__strict__/scripts/gate_keeper.test.py",
    TEMPLATES / "__strict__/scripts/gate_locks.py",
    TEMPLATES / "__strict__/scripts/gate_locks.test.py",
    TEMPLATES / "__strict__/scripts/gate_main_branch.py",
    TEMPLATES / "__strict__/scripts/gate_main_branch.test.py",
    TEMPLATES / "__strict__/scripts/gate_processes.py",
    TEMPLATES / "__strict__/scripts/gate_remote.py",
    TEMPLATES / "__strict__/scripts/gate_remote.test.py",
    TEMPLATES / "__strict__/scripts/gate_remote_host.py",
    TEMPLATES / "__strict__/scripts/gate_results.py",
    TEMPLATES / "__strict__/scripts/gate_results.test.py",
    TEMPLATES / "__strict__/scripts/gate_sched.py",
    TEMPLATES / "__strict__/scripts/gate_sched.test.py",
    TEMPLATES / "__strict__/scripts/gate_timing.py",
    TEMPLATES / "__strict__/scripts/gate_timing.test.py",
    TEMPLATES / "scripts/process_runner.py",
    TEMPLATES / "scripts/step_count.py",
)


class GateTemplateTests(unittest.TestCase):
    def test_template_gate_suite_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / "gate.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=120,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)

    def test_template_gate_sched_suite_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / "gate_sched.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=120,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)

    def test_template_gate_disk_suite_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / "gate_disk.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=120,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)

    def test_template_gate_locks_suite_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / "gate_locks.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=120,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)

    def test_template_gate_keeper_suite_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / "gate_keeper.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=120,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)

    def test_template_gate_admission_suite_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / "gate_admission.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=120,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)

    def test_template_gate_compiler_suite_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / "gate_compiler.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=120,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)

    def test_template_gate_host_suite_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / "gate_host.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=120,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)

    def test_template_gate_main_branch_suite_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / "gate_main_branch.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=120,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)

    def test_template_gate_remote_suite_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / "gate_remote.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=300,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)

    def test_template_gate_results_suite_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / "gate_results.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=120,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)

    def test_template_gate_timing_suite_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            for source in SCRIPTS:
                shutil.copy(source, directory)
            result = run_process(
                [sys.executable, str(Path(directory) / "gate_timing.test.py")],
                capture_output=True,
                text=True,
                check=False,
                timeout=120,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK", result.stderr)


if __name__ == "__main__":
    unittest.main()
