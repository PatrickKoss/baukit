#!/usr/bin/env python3

import importlib.util
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("reconcile-env.py")
SPEC = importlib.util.spec_from_file_location("reconcile_env", SCRIPT)
if SPEC is None or SPEC.loader is None:
    raise RuntimeError(f"cannot load {SCRIPT}")
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)
reconcile = MODULE.reconcile


class ReconcileEnvTest(unittest.TestCase):
    def test_cli_reports_names_without_values(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            example = root / ".env.example"
            env = root / ".env"
            example.write_bytes(b"SECRET=do-not-print-this\n")

            completed = subprocess.run(
                [sys.executable, str(SCRIPT), str(example), str(env)],
                check=True,
                capture_output=True,
                text=True,
            )

            self.assertEqual(completed.stdout, "added SECRET\n")
            self.assertNotIn("do-not-print-this", completed.stdout)
            self.assertEqual(completed.stderr, "")

    def test_cli_warns_about_keys_the_example_dropped_without_changing_them(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            example = root / ".env.example"
            env = root / ".env"
            example.write_bytes(b"KEPT=1\n")
            original = b"KEPT=1\nexport STALE=secret-value\n"
            env.write_bytes(original)

            completed = subprocess.run(
                [sys.executable, str(SCRIPT), str(example), str(env)],
                check=True,
                capture_output=True,
                text=True,
            )

            self.assertEqual(completed.stdout, "")
            self.assertIn("STALE", completed.stderr)
            self.assertIn("no longer lists", completed.stderr)
            self.assertNotIn("secret-value", completed.stderr)
            self.assertEqual(env.read_bytes(), original)

    def test_cli_fills_an_absent_or_empty_key_and_keeps_a_chosen_value(self) -> None:
        for example, before, after in (
            (None, None, b"PREFIX=demo\n"),
            (None, b"OTHER=1", b"OTHER=1\nPREFIX=demo\n"),
            (b"PREFIX=\n", None, b"PREFIX=demo\n"),
            (b"OTHER=1\n", b"PREFIX=\r\nOTHER=2\n", b"PREFIX=demo\r\nOTHER=2\n"),
            (b"OTHER=1\n", b"export PREFIX=mine\nOTHER=2\n", b"export PREFIX=mine\nOTHER=2\n"),
        ):
            with (
                self.subTest(example=example, before=before),
                tempfile.TemporaryDirectory() as name,
            ):
                example_path = Path(name) / ".env.example"
                env = Path(name) / ".env"
                if example is not None:
                    example_path.write_bytes(example)
                if before is not None:
                    env.write_bytes(before)
                command = [sys.executable, str(SCRIPT), str(example_path), str(env)]

                for _ in range(2):
                    completed = subprocess.run(
                        [*command, "--fill", "PREFIX=demo"],
                        check=True,
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(completed.stderr, "")
                    self.assertEqual(env.read_bytes(), after)

    def test_preserves_existing_bytes_and_appends_in_example_order(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            example = root / ".env.example"
            env = root / ".env"
            example.write_bytes(
                b'# defaults\nFIRST=example\nexport SECOND="two words"\nBLANK=\n# DISABLED=no\n'
            )
            original = b"# local choices\r\nFIRST='custom value'\r\nBLANK=\r\nTAIL=yes"
            env.write_bytes(original)

            added = reconcile(example, env)

            self.assertEqual(added, ["SECOND"])
            self.assertEqual(env.read_bytes(), original + b'\nexport SECOND="two words"\n')

    def test_creates_file_from_active_assignments(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            example = root / ".env.example"
            env = root / ".env"
            example.write_bytes(b"# comment\nONE=1\n\nexport TWO='2'\n")

            self.assertEqual(reconcile(example, env), ["ONE", "TWO"])
            self.assertEqual(env.read_bytes(), b"ONE=1\nexport TWO='2'\n")

    def test_existing_duplicate_is_preserved_and_counts_as_present(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            example = root / ".env.example"
            env = root / ".env"
            example.write_bytes(b"TOKEN=example\n")
            original = b"export TOKEN=first\nTOKEN=second\n"
            env.write_bytes(original)

            self.assertEqual(reconcile(example, env), [])
            self.assertEqual(env.read_bytes(), original)

    def test_first_example_duplicate_wins_and_second_run_is_no_op(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            example = root / ".env.example"
            env = root / ".env"
            example.write_bytes(b"DUPLICATE=first\nDUPLICATE=second\nNEXT=3\n")

            self.assertEqual(reconcile(example, env), ["DUPLICATE", "NEXT"])
            first_result = env.read_bytes()
            self.assertEqual(first_result, b"DUPLICATE=first\nNEXT=3\n")
            self.assertEqual(reconcile(example, env), [])
            self.assertEqual(env.read_bytes(), first_result)


if __name__ == "__main__":
    unittest.main()
