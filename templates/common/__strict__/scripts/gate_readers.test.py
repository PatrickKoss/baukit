#!/usr/bin/env python3
"""Plants readers of a replaced folder in a scratch product and runs test-inventory.py on it."""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("test-inventory.py").resolve()
GATE = """#!/bin/sh
step_unit() {
  corepack "$pnpm_package" --dir mobile exec jest
  corepack "$pnpm_package" --dir mobile run check
  python3 tools/run.py
}
step_flows() {
  bash mobile/flows.sh
}
step_lint() {
  python3 tools/lint.py
}
step_images() {
  python3 tools/images.py
}
[ "$1" = --list-steps ] || exit 0
echo "unit mobile - selected -"
echo "flows mobile unit selected -"
echo "lint fast - always -"
echo "images images - always -"
"""
INVENTORY = """
gate = ["scripts/quality-gate.sh"]
[[run]]
step = "unit"
files = ["mobile/src/*.test.ts"]
evidence = ["exec jest"]
"""
MANIFEST = """
[quality]
affected_replaces = ["mobile/.flows/**"]
[quality.affected]
"mobile/**" = ["mobile"]
"mobile/.flows/**" = ["flows"]
"mobile/.flows/screens*" = ["mobile"]
"""
FOLDER_READER = "readdirSync('.flows');\n"


class ReaderTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        for path, text in {
            "scripts/quality-gate.sh": GATE,
            "scripts/test-inventory.toml": INVENTORY,
            "baukit.toml": MANIFEST,
            "mobile/package.json": '{"scripts": {"check": "pnpm run inner", "inner": "node c.mjs"}}',
            "mobile/c.mjs": "read('.flows/screens.yaml');\n",
            "mobile/flows.sh": "maestro test .flows/*.yaml\n",
            "mobile/.flows/a.yaml": "",
            "mobile/.flows/screens.yaml": "",
            "tools/run.py": "import helper\n",
            "tools/lint.py": "GLOB = 'mobile/.flows'\n",
            "tools/helper.py": "",
            "tools/images.py": "",
        }.items():
            self.write(path, text)

    def write(self, path: str, text: str) -> None:
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding="utf-8")

    def replace(self, path: str, old: str, new: str) -> None:
        text = (self.root / path).read_text(encoding="utf-8")
        self.assertIn(old, text)
        self.write(path, text.replace(old, new))

    def inventory(self) -> subprocess.CompletedProcess:
        return subprocess.run(
            [sys.executable, str(SCRIPT)],
            cwd=self.root,
            env=os.environ | {"BAUKIT_GATE_COUNTS": str(self.root / "counts")},
            capture_output=True,
            text=True,
            check=False,
        )

    def assert_clean(self) -> str:
        result = self.inventory()
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def assert_found(self, file: str, step: str) -> None:
        result = self.inventory()
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn(f"{file} names mobile/.flows and step `{step}` runs it", result.stderr)

    def test_listed_steps_and_steps_of_every_change_may_read_the_folder(self) -> None:
        self.assert_clean()

    def test_finds_a_reader_in_a_step_that_the_glob_leaves_out(self) -> None:
        for path, text in {
            "mobile/src/a.test.ts": FOLDER_READER,
            "mobile/src/b.test.ts": "import rows from '../.flows/a.yaml';\n",
            "mobile/src/c.test.ts": "read(`../.flows/${name}.yaml`);\n",
            "mobile/src/d.test.ts": "read('../.flows/scr' + rest);\n",
            "mobile/src/e.test.ts": 'glob("mobile/.flows/*.yaml");\n',
            "mobile/c.mjs": FOLDER_READER,
            "tools/run.py": "os.listdir(ROOT / 'mobile' / '.flows')\n",
            "tools/helper.py": "FLOWS = 'mobile/.flows/'\n",
        }.items():
            with self.subTest(path=path):
                file = self.root / path
                before = file.read_text(encoding="utf-8") if file.exists() else None
                self.write(path, text)
                self.assert_found(path, "unit")
                file.unlink() if before is None else self.write(path, before)

    def test_finds_a_reader_behind_an_import(self) -> None:
        self.write("mobile/src/a.test.ts", "import { load } from './support/load';\n")
        self.write("mobile/src/support/load.ts", FOLDER_READER)
        self.assert_found("mobile/src/support/load.ts", "unit")

    def test_finds_a_reader_in_the_step_itself(self) -> None:
        self.replace("scripts/quality-gate.sh", "  python3 tools/run.py", "  ls mobile/.flows")
        self.assert_found("the gate script's step_unit", "unit")

    def test_the_wide_rule_of_one_file_covers_its_readers_only(self) -> None:
        self.replace("baukit.toml", '"mobile/.flows/screens*" = ["mobile"]\n', "")
        self.assert_found("mobile/c.mjs", "unit")

    def test_adding_the_step_to_the_glob_settles_the_finding(self) -> None:
        self.write("mobile/src/a.test.ts", FOLDER_READER)
        self.replace("baukit.toml", '["flows"]', '["flows", "unit"]')
        self.assert_clean()

    def test_an_image_step_with_inputs_of_its_own_has_to_name_the_folder(self) -> None:
        self.write("tools/images.py", "copy('mobile/.flows')\n")
        self.assert_clean()
        self.write("baukit.toml", MANIFEST + '[quality.cache]\nimage_inputs = ["backend/**"]\n')
        self.assert_found("tools/images.py", "images")
        self.replace("baukit.toml", '"backend/**"', '"mobile/.flows/**"')
        self.assert_clean()

    def test_a_home_folder_a_comment_and_a_file_of_a_test_are_no_readers(self) -> None:
        self.write(
            "mobile/src/a.test.ts",
            "// reads .flows\nrun('~/.flows/bin');\nwrite(root + '/.flows/made-up.yaml');\n",
        )
        self.write("tools/helper.py", 'home = "${FLOWS_DIR:-$HOME/.flows}"\nx = "a.flows"\n')
        self.assert_clean()

    def test_a_waiver_needs_a_reason_and_a_file(self) -> None:
        self.write("mobile/src/a.test.ts", FOLDER_READER + "run('tools/start.sh');\n")
        self.write("tools/start.sh", "ls mobile/.flows\n")
        waiver = '[[not_read]]\nfiles = ["mobile/src/a.test.ts"]\nreason = "own files"\n'
        self.write("scripts/test-inventory.local.toml", waiver)
        self.assert_clean()
        self.write("scripts/test-inventory.local.toml", waiver.replace("own files", ""))
        self.assertIn("gives no reason", self.inventory().stderr)
        self.write("scripts/test-inventory.local.toml", waiver.replace("a.test.ts", "z.test.ts"))
        self.assertIn("matches no file that needs it", self.inventory().stderr)

    def test_prints_a_reader_that_no_step_leads_to(self) -> None:
        self.write("tools/loose.py", "os.listdir('mobile/.flows')\n")
        self.assertIn("tools/loose.py names a replaced folder", self.assert_clean())

    def test_a_product_without_a_replacing_glob_is_not_searched(self) -> None:
        self.write("mobile/src/a.test.ts", FOLDER_READER)
        self.replace("baukit.toml", 'affected_replaces = ["mobile/.flows/**"]\n', "")
        self.assert_clean()

    def test_a_glob_that_names_one_file_and_a_glob_without_a_folder(self) -> None:
        self.write("mobile/table.json", "")
        self.write("mobile/src/a.test.ts", "import rows from '../table.json';\n")
        self.replace("baukit.toml", '["mobile/.flows/**"]', '["mobile/table.json", "**/x"]')
        self.replace(
            "baukit.toml", '"mobile/**" =', '"mobile/table.json" = ["flows"]\n"mobile/**" ='
        )
        result = self.inventory()
        self.assertIn("mobile/src/a.test.ts names mobile/table.json", result.stderr)
        self.assertIn('"**/x" starts with no folder', result.stderr)


if __name__ == "__main__":
    unittest.main()
