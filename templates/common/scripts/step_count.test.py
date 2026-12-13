#!/usr/bin/env python3

import importlib
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
step_count = importlib.import_module("step_count")


class NoteTest(unittest.TestCase):
    def test_records_join_the_file_of_the_step(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            counts = Path(work) / "counts"
            with mock.patch.dict(os.environ, {step_count.COUNTS_VARIABLE: str(counts)}):
                step_count.note("checked 2 files")
                step_count.note("skipped 1 too large")
            self.assertEqual(counts.read_text(), "checked 2 files\nskipped 1 too large\n")

    def test_outside_a_gate_step_nothing_is_written(self) -> None:
        environment = step_count.environment_without_counts()
        with mock.patch.dict(os.environ, environment, clear=True):
            step_count.note("checked 2 files")


if __name__ == "__main__":
    unittest.main()
