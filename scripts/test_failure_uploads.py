from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
UPLOAD = "uses: actions/upload-artifact@"
MAESTRO_COMMANDS = re.compile(r"commands-[^/]*\.json|/$|/\*\*?$")


def upload_paths(workflow: Path, artifact: str) -> list[str]:
    steps = workflow.read_text().split(UPLOAD)[1:]
    step = next(step for step in steps if f"name: {artifact}\n" in step)
    block = re.search(r"^( +)path: \|\n((?:\1  .+\n?)+)", step, re.MULTILINE)
    if block:
        return [line.strip() for line in block[2].splitlines()]
    return re.findall(r"^ +path: (.+)$", step, re.MULTILINE)[:1]


class FailureUploadsTest(unittest.TestCase):
    def test_a_failed_exploration_uploads_the_trace_file_and_nothing_beside_it(self) -> None:
        script = (ROOT / "templates/web/web/scripts/ui-explore.mjs").read_text()
        trace = re.search(r"const TRACE = '(.+)'", script)
        self.assertIsNotNone(trace)
        workflow = ROOT / "templates/web/.github/workflows/ui-explore.yml"
        self.assertEqual(upload_paths(workflow, "ui-explore-trace"), [f"web/{trace[1]}"])

    def test_the_ios_upload_leaves_out_the_text_that_a_flow_types(self) -> None:
        paths = upload_paths(ROOT / ".github/workflows/ci.yml", "generated-mobile-ios-e2e-failure")
        self.assertIn(".generated-native-fixture/fixture/mobile/.qa/ios-build.log", paths)
        self.assertEqual([path for path in paths if MAESTRO_COMMANDS.search(path)], [])


if __name__ == "__main__":
    unittest.main()
