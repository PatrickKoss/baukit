import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


class StepCountTests(unittest.TestCase):
    def test_the_repository_and_its_products_count_with_the_same_code(self):
        template = ROOT / "templates/common/scripts/step_count.py"
        own = ROOT / "scripts/step_count.py"
        self.assertEqual(own.read_text(), template.read_text())


if __name__ == "__main__":
    unittest.main()
