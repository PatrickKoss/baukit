import os
import sys
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/template_duplicates.py"
JSCPD = ROOT / "typescript/node_modules/.bin/jscpd"
PRODUCT_SCRIPTS = (
    ROOT / "templates/common/__strict__/scripts/new-clones.py",
    ROOT / "templates/common/scripts/process_runner.py",
    ROOT / "templates/common/scripts/step_count.py",
)
BAUKIT = """#!{python}
import pathlib, shutil, sys
name, parent = sys.argv[2], sys.argv[sys.argv.index("--dir") + 1]
if sys.argv[sys.argv.index("--baukit-path") + 1] != "{crates}":
    sys.exit("baukit-core: no published version matches")
root = pathlib.Path(parent, name)
(root / "scripts").mkdir(parents=True)
for script in {scripts}:
    shutil.copy(script, root / "scripts")
body = "".join(f"  total += (input[{{n}}] ?? {{n}}) * {{n + 3}};\\n" for n in range(12))
copies = {copies} if "clerk" in name else ["mobile/one.ts"]
for path in copies:
    file = root / path
    file.parent.mkdir(parents=True, exist_ok=True)
    function = file.stem
    file.write_text(f"export function {{function}}(input: number[]) {{{{\\n{{body}}}}}}\\n")
"""


class TemplateDuplicatesTests(unittest.TestCase):
    def check(self, *copies):
        with tempfile.TemporaryDirectory() as directory:
            baukit = Path(directory, "baukit")
            scripts = [str(path) for path in PRODUCT_SCRIPTS]
            baukit.write_text(
                BAUKIT.format(
                    python=sys.executable,
                    scripts=scripts,
                    copies=list(copies),
                    crates=ROOT / "rust",
                )
            )
            baukit.chmod(0o755)
            return run_process(
                ["python3", str(SCRIPT), str(baukit), str(JSCPD)],
                env={**os.environ, "PYTHONPATH": str(ROOT / "scripts")},
                capture_output=True,
                text=True,
            )

    def test_a_clone_in_one_flavor_fails_and_names_the_flavor_and_both_files(self):
        result = self.check("mobile/one.ts", "mobile/two.ts")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("mobile/one.ts:", result.stdout)
        self.assertIn("mobile/two.ts:", result.stdout)
        self.assertIn("template-duplicates: clerk render clones", result.stderr)

    def test_the_same_code_in_web_and_mobile_passes(self):
        result = self.check("web/one.ts", "mobile/one.ts")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
