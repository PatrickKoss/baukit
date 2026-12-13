from __future__ import annotations

import os
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

SCRIPT = Path(__file__).with_name("ui-explore-nightly.sh")
VIOLATION = 2
FAKE_BAUKIT = """#!/bin/sh
mkdir -p ".generated-fixture/ui-explore/$2/web"
"""
FAKE_MAKE = f"""#!/bin/sh
echo "$2 $*" >> "$FAKE_MAKE_CALLS"
mkdir -p "$2/web/reports/ui-explore"
echo found > "$2/web/reports/ui-explore/trace"
case "$2" in *"/$FAILING_PRODUCT") exit {VIOLATION} ;; esac
"""
NOTHING = "#!/bin/sh\n"


def write_programs(programs: dict[Path, str]) -> None:
    for path, text in programs.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        path.chmod(0o755)


class UiExploreNightlyTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name) / "repository"
        self.programs = Path(directory.name) / "bin"
        self.calls = Path(directory.name) / "calls"
        write_programs(
            {
                self.programs / "cargo": NOTHING,
                self.programs / "corepack": NOTHING,
                self.programs / "make": FAKE_MAKE,
                self.root / "scripts" / "build-fixture-ts-packages.sh": NOTHING,
                self.root / "cli" / "target" / "debug" / "baukit": FAKE_BAUKIT,
            }
        )
        shutil.copy(SCRIPT, self.root / "scripts")

    def explore(self, failing_product: str) -> tuple[int, str]:
        environment = {
            **os.environ,
            "PATH": f"{self.programs}{os.pathsep}{os.environ['PATH']}",
            "FAKE_MAKE_CALLS": str(self.calls),
            "FAILING_PRODUCT": failing_product,
        }
        script = self.root / "scripts" / SCRIPT.name
        run = run_process(["bash", str(script)], env=environment, capture_output=True, text=True)
        return run.returncode, run.stderr

    def test_a_finding_fails_the_run_after_both_products_and_keeps_the_traces(self) -> None:
        status, errors = self.explore("public-fixture")
        explored = [Path(call.split()[0]).name for call in self.calls.read_text().splitlines()]
        traces = self.root / ".ci-gate" / "ui-explore"

        self.assertEqual(status, 1, errors)
        self.assertEqual(explored, ["public-fixture", "sign-in-fixture"])
        self.assertIn("failed in public-fixture;", errors)
        self.assertTrue((traces / "public-fixture" / "trace").is_file())
        self.assertTrue((traces / "sign-in-fixture" / "trace").is_file())

    def test_passes_when_neither_product_has_a_finding(self) -> None:
        self.assertEqual(self.explore("none")[0], 0)


if __name__ == "__main__":
    unittest.main()
