"""The parts of measure-postgres-wal.py that need no PostgreSQL."""

from __future__ import annotations

import importlib.util
import sys
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("measure-postgres-wal.py")
spec = importlib.util.spec_from_file_location("measure_postgres_wal", SCRIPT)
assert spec is not None and spec.loader is not None
measure = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = measure
spec.loader.exec_module(measure)


class MeasurePostgresWalTest(unittest.TestCase):
    def test_variants_compare_the_shipped_wal_settings_with_the_defaults(self) -> None:
        found = measure.variants(measure.BASE)

        self.assertEqual(found["defaults"], {})
        self.assertEqual(set(found["shipped"]), set(measure.WAL_PARAMETERS))
        self.assertEqual(
            found["no-compression"],
            {k: v for k, v in found["shipped"].items() if k != "wal_compression"},
        )

    def test_the_image_is_the_pinned_one_of_the_catalog(self) -> None:
        self.assertRegex(measure.pinned_image(measure.BASE), r"postgresql:18\.\S+@sha256:")

    def test_a_phase_is_growth_per_hour(self) -> None:
        before = measure.Sample(0, 10 * measure.MIB, 100, 5 * measure.MIB)
        after = measure.Sample(1800, 40 * measure.MIB, 400, 9 * measure.MIB)

        self.assertEqual(measure.phase(before, after), measure.Phase(60, 8, 600))

    def test_the_last_replay_in_the_log_counts(self) -> None:
        line = "LOG:  redo done at 0/5 system usage: CPU: user: 0.1 s, system: 0.0 s, elapsed: {} s"

        self.assertEqual(
            measure.redo_seconds("\n".join([line.format("1.50"), line.format("2.25")])), 2.25
        )
        with self.assertRaises(ValueError):
            measure.redo_seconds("LOG:  database system was shut down")


if __name__ == "__main__":
    unittest.main()
