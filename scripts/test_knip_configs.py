import re
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
KNIP = ROOT / "typescript/node_modules/.bin/knip"
CONFIGS = {
    "templates/web/web/knip.json": "src/main.tsx",
    "templates/mobile/mobile/knip.json": "app/index.tsx",
    "typescript/knip.json": "packages/sample/src/index.ts",
}
CYCLE = {
    "a.ts": "import { b } from './b';\nexport const a = (): number => b();\n",
    "b.ts": "import { a } from './a';\nexport const b = (): number => a();\n",
}


class KnipConfigTests(unittest.TestCase):
    def check(self, config, entry, files, entry_text):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "knip.json").write_text(
                re.sub(r"{%.*?%}", "", (ROOT / config).read_text(), flags=re.S)
            )
            (root / "package.json").write_text('{"name": "root", "private": true}')
            package = root
            if "packages/" in entry:
                (root / "pnpm-workspace.yaml").write_text("packages: ['packages/*']\n")
                package = root / "packages/sample"
                package.mkdir(parents=True)
                (package / "package.json").write_text('{"name": "s", "main": "src/index.ts"}')
            source = package / "src"
            source.mkdir()
            for name, text in files.items():
                (source / name).write_text(text)
            (root / entry).parent.mkdir(exist_ok=True)
            (root / entry).write_text(entry_text)
            return run_process(
                [str(KNIP), "--production", "--no-progress"],
                cwd=root,
                capture_output=True,
                text=True,
            )

    def test_configs_fail_on_unused_exports_and_cycles(self):
        for config, entry in CONFIGS.items():
            prefix = "../src" if entry.startswith("app/") else "."
            use = f"import {{ a }} from '{prefix}/a';\na();\n"
            used = "export const a = (): number => 1;\n"
            cases = {
                "clean": ({"a.ts": used}, 0, ""),
                "unused export": ({"a.ts": used + "export const extra = 1;\n"}, 1, "extra"),
                "cycle": (CYCLE, 1, "Circular dependencies"),
            }
            for name, (files, code, output) in cases.items():
                with self.subTest(config=config, case=name):
                    result = self.check(config, entry, files, use)
                    self.assertEqual(result.returncode, code, result.stdout + result.stderr)
                    self.assertIn(output, result.stdout)

    def test_app_configs_treat_test_support_modules_as_test_code(self):
        test = "import {{ rule }} from './{module}';\nexport const checked = rule;\n"
        for config, entry in CONFIGS.items():
            if config.startswith("typescript/"):
                continue
            prefix = "../src" if entry.startswith("app/") else "."
            use = f"import {{ a }} from '{prefix}/a';\na();\n"
            used = "export const a = (): number => 1;\n"
            rule = "export const rule = 1;\n"
            cases = {
                "test support": ("rules.test-support", 0),
                "production module": ("rules", 1),
            }
            for name, (module, code) in cases.items():
                files = {
                    "a.ts": used,
                    f"{module}.ts": rule,
                    "rules.test.ts": test.format(module=module),
                }
                with self.subTest(config=config, case=name):
                    result = self.check(config, entry, files, use)
                    self.assertEqual(result.returncode, code, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
