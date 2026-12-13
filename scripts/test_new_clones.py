import json
import os
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "templates/common/__strict__/scripts/new-clones.py"
JSCPD = ROOT / "typescript/node_modules/.bin/jscpd"
FUNCTION = "export function {name}(input: number[]): number {{\n{body}  return total;\n}}\n"
BODY = "  let total = 0;\n" + "".join(
    f"  total += (input[{index}] ?? {index}) * {index + 3};\n" for index in range(12)
)


class NewClonesTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.git("init", "-q")
        self.write("one.ts", "one")
        self.write("two.ts", "two")
        self.git("add", "-A")
        self.git("commit", "-qm", "base")

    def git(self, *arguments):
        identity = ["-c", "user.name=test", "-c", "user.email=test@example.com"]
        identity += ["-c", "commit.gpgsign=false"]
        result = run_process(
            ["git", *identity, *arguments], cwd=self.root, capture_output=True, text=True
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def write(self, path, name, body=BODY):
        (self.root / path).write_text(FUNCTION.format(name=name, body=body))

    def head(self):
        result = run_process(
            ["git", "rev-parse", "HEAD"], cwd=self.root, capture_output=True, text=True
        )
        return result.stdout.strip()

    def reformat_base_clones(self):
        """Commits the base clones without semicolons, then a reformat commit that adds them."""
        unformatted = BODY.replace(";\n", "\n")
        self.write("one.ts", "one", unformatted)
        self.write("two.ts", "two", unformatted)
        self.git("commit", "-qam", "unformatted base")
        base = self.head()
        self.write("one.ts", "one")
        self.write("two.ts", "two")
        self.git("commit", "-qam", "reformat")
        return base, self.head()

    def check(self, base="HEAD"):
        return run_process(
            ["python3", str(SCRIPT), base, str(JSCPD)],
            cwd=self.root,
            env={**os.environ, "PYTHONPATH": str(ROOT / "scripts")},
            capture_output=True,
            text=True,
        )

    def test_clone_from_the_base_passes(self):
        result = self.check()
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_editing_a_base_clone_passes(self):
        body = BODY.replace("input[0] ??", "input[1] ??")
        self.write("one.ts", "one", body)
        self.write("two.ts", "two", body)
        result = self.check()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_new_copy_fails_and_names_both_files(self):
        for staged in (False, True):
            with self.subTest(staged=staged):
                self.write("three.ts", "three")
                if staged:
                    self.git("add", "-A")
                result = self.check()
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("three.ts:", result.stdout)

    def copy_to_generated_client_and(self, path):
        (self.root / ".jscpd.json").write_text('{"ignore": ["**/*.test.*"]}')
        (self.root / "baukit.toml").write_text(
            '[openapi]\nconsumers = ["packages/client/src/openapi.ts"]\n'
        )
        for name in ("packages/client/src/openapi.ts", path):
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            self.write(name, "copy")

    def test_a_generated_client_and_the_configured_files_are_ignored(self):
        self.copy_to_generated_client_and("three.test.ts")
        result = self.check()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_a_file_next_to_the_generated_client_is_checked(self):
        self.copy_to_generated_client_and("packages/client/src/three.ts")
        result = self.check()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("packages/client/src/three.ts:", result.stdout)
        self.assertNotIn("openapi.ts", result.stdout)

    def test_a_reformat_in_the_blame_ignore_file_adds_no_clone(self):
        base, reformat = self.reformat_base_clones()
        self.assertEqual(self.check(base).returncode, 1)
        (self.root / ".git-blame-ignore-revs").write_text(f"# prettier\n{reformat}\n")
        result = self.check(base)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_a_copy_after_an_ignored_reformat_still_fails(self):
        base, reformat = self.reformat_base_clones()
        (self.root / ".git-blame-ignore-revs").write_text(f"{reformat}\n")
        self.git("add", "-A")
        self.git("commit", "-qm", "ignore the reformat")
        self.write("three.ts", "three")
        self.git("add", "-A")
        self.git("commit", "-qm", "copy")
        result = self.check(base)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("three.ts:", result.stdout)

    def test_broken_scan_fails(self):
        (self.root / ".jscpd.json").write_text(json.dumps({"format": ["python"]}))
        self.assertNotEqual(self.check().returncode, 0)


if __name__ == "__main__":
    unittest.main()
