import sys
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

SCRIPT = Path(__file__).resolve().parent / "measure-e2e-workers.py"
GATE = """\
echo "$E2E_WORKERS $2" >>ran
echo "  2 flaky"
[ "$E2E_WORKERS $2" != "8 webkit-repeats" ] || [ ! -f fail ] || exit 1
"""


class MeasureE2eWorkersTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        (self.root / "product/scripts").mkdir(parents=True)
        (self.root / "product/scripts/quality-gate.sh").write_text(GATE)

    def measure(self, *arguments):
        return run_process(
            [
                sys.executable,
                str(SCRIPT),
                str(self.root / "product"),
                "--logs",
                str(self.root / "logs"),
                "--start-load",
                "100000",
                *arguments,
            ],
            capture_output=True,
            text=True,
        )

    def ran(self):
        return (self.root / "product/ran").read_text().splitlines()

    def test_every_round_reverses_the_order_of_the_counts(self):
        result = self.measure("--workers", "4", "8", "--rounds", "2", "--steps", "playwright")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.ran(), [f"{count} playwright" for count in (4, 8, 8, 4)])

    def test_the_table_counts_passes_and_flaky_tests_per_count(self):
        (self.root / "product/fail").touch()
        result = self.measure("--rounds", "1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("8 workers failed in webkit-repeats", result.stdout)
        rows = [line.split(" | ") for line in result.stdout.splitlines() if line.startswith("| ")]
        rows = {row[0].strip("| "): row for row in rows}
        self.assertEqual(rows["4"][1], "1 of 1")
        self.assertEqual(rows["4"][5].strip("| "), "4")
        self.assertEqual(rows["8"][1:4], ["0 of 1", "none", "none"])

    def test_a_count_of_zero_is_rejected(self):
        self.assertEqual(self.measure("--workers", "0").returncode, 2)


if __name__ == "__main__":
    unittest.main()
