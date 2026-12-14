import re
import unittest

from process_runner import run_process
from test_strict_gate_helpers import GATE

JINJA = re.compile(r"\{%.*?%\}", re.S)
USAGE_FUNCTION = re.compile(r"^\w*usage\(\) \{\n.*?^\}\n", re.M | re.S)
OPTIONS = re.compile(r'^case "\$\{1:-\}" in\n.*?^esac\n', re.M | re.S)


class StrictGateUsageTests(unittest.TestCase):
    def gate(self, *arguments):
        source = JINJA.sub("", GATE.read_text())
        script = "set -eu\n" + "".join(USAGE_FUNCTION.findall(source) + OPTIONS.findall(source))
        return run_process(["sh", "-c", script, "sh", *arguments], capture_output=True, text=True)

    def test_help_goes_to_stdout(self):
        for option in ("--help", "-h"):
            with self.subTest(option):
                result = self.gate(option)
                self.assertEqual((result.returncode, result.stderr), (0, ""))
                self.assertTrue(result.stdout.startswith("usage: sh scripts/quality-gate.sh "))

    def test_a_wrong_option_fails_and_prints_the_usage_to_stderr(self):
        for arguments in (("--nope",), ("--step",)):
            with self.subTest(arguments):
                result = self.gate(*arguments)
                self.assertEqual((result.returncode, result.stdout), (2, ""))
                self.assertTrue(result.stderr.startswith("usage: sh scripts/quality-gate.sh "))


if __name__ == "__main__":
    unittest.main()
