"""No script loses its cleanup to a trap on a stop signal."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
EXIT_ONLY_TRAP = re.compile(
    r"\btrap\s+(['\"])\s*exit\s+\d+\s*;?\s*\1\s+[A-Z ]*\b(?:INT|TERM|HUP)\b"
)
BACKGROUND_SUBSHELL = re.compile(r"^( *)\($.*?^\1\) &$", re.MULTILINE | re.DOTALL)
EXITS_ONLY = {
    "templates/mobile/mobile/Makefile",
    "templates/mobile/mobile/scripts/qa/android-broker.sh",
    "templates/mobile/mobile/scripts/qa/run-maestro.sh",
}


def tracked(*suffixes: str) -> dict[str, str]:
    listed = run_process(
        ["git", "ls-files", "-z"], cwd=ROOT, check=True, capture_output=True, text=True
    )
    return {
        name: (ROOT / name).read_text()
        for name in listed.stdout.split("\0")
        if name.endswith(suffixes) or Path(name).name.startswith("Makefile")
    }


class SignalTrapsTest(unittest.TestCase):
    def test_no_script_loses_its_cleanup_to_a_signal_trap_that_only_exits(self) -> None:
        found = {
            name
            for name, text in tracked(".sh", ".yaml", ".yml").items()
            if EXIT_ONLY_TRAP.search(BACKGROUND_SUBSHELL.sub("", text))
        }
        self.assertEqual(found, EXITS_ONLY)


if __name__ == "__main__":
    unittest.main()
