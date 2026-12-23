#!/usr/bin/env python3
"""Asks for the cache keys of a scratch repository with the step `images`."""

import contextlib
import importlib
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))

gate = importlib.import_module("gate")
gate_images = importlib.import_module("gate_images")
results = importlib.import_module("gate_results")

STEPS = [
    results.StepSpec("images", "always", frozenset({"images"})),
    results.StepSpec("lint", "always", frozenset({"lint", "fast"})),
]
LIST_SCRIPT = "print('backend/lib.rs')\nprint('web/copied.json')\n"
AFFECTED = {
    "backend/**": ["backend"],
    "web/**": ["web"],
    "deploy/**": ["images"],
    "docs/**": [],
    "scripts/x.sh": ["lint"],
}
SCOPE = {
    "BAUKIT_GATE_MODE": "affected",
    "BAUKIT_GATE_TOKENS": "web",
    "BAUKIT_GATE_RUST_PACKAGES": "app",
}


class ImageKeyTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name) / "repo"
        self.root.mkdir()
        self.enterContext(contextlib.chdir(self.root))
        for path in (
            "backend/lib.rs",
            "web/copied.json",
            "web/app.ts",
            "docs/a.md",
            "deploy/scan.yaml",
            "unmapped",
        ):
            self.write(path, "one")
        self.write("scripts/quality-gate.sh", "step_images() {\n  build\n}\n")
        self.write("scripts/x.sh", "true\n")
        self.write("scripts/backend-image-inputs.py", LIST_SCRIPT)
        self.git("init", "-q")
        self.commit()

    def write(self, path: str, text: str) -> None:
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)

    def git(self, *arguments: str) -> str:
        identity = ["-c", "user.name=gate", "-c", "user.email=gate@example.invalid"]
        return subprocess.run(
            ["git", *identity, *arguments], check=True, capture_output=True, text=True
        ).stdout.strip()

    def commit(self) -> None:
        self.git("add", "-A")
        self.git("commit", "-qm", "change", "--allow-empty")

    def open(self, environment=None, **cache) -> results.ResultCache:
        settings = {"quality": {"affected": AFFECTED, "cache": cache}}
        request = results.CacheRequest(
            STEPS,
            settings,
            gate.input_map(settings),
            results.Machinery(self.root / "absent", ()),
            {"XDG_CACHE_HOME": str(self.root.parent / "cache"), **(environment or {})},
            prober=lambda command: "1",
            find_reads=lambda steps, tracked: gate_images.image_reads(
                steps,
                tracked,
                settings=settings,
                script="sh scripts/quality-gate.sh",
                matches=gate.matches,
            ),
        )
        opened, line = results.open_cache(request, results.run_git)
        assert opened is not None, line
        return opened

    def key(self, environment=None, **cache) -> str:
        return self.open(environment, **cache).keys["images"]

    def changes_key(self, path: str, **cache) -> bool:
        environment = {"BAUKIT_GATE_BASE": self.git("rev-parse", "HEAD")}
        before = self.key(environment, **cache)
        self.write(path, (self.root / path).read_text() + "\n")
        self.commit()
        return self.key(environment, **cache) != before

    def test_only_a_file_the_step_reads_changes_its_key(self) -> None:
        for path in ("web/app.ts", "docs/a.md", "scripts/x.sh"):
            with self.subTest(path=path):
                self.assertFalse(self.changes_key(path))
        for path in ("backend/lib.rs", "web/copied.json", "deploy/scan.yaml", "unmapped"):
            with self.subTest(path=path):
                self.assertTrue(self.changes_key(path))

    def test_the_key_leaves_out_the_scope_the_step_does_not_read(self) -> None:
        before = self.key()
        tokens = {name: value for name, value in SCOPE.items() if name != "BAUKIT_GATE_MODE"}
        self.assertEqual(self.key(tokens), before)
        self.assertNotEqual(self.key(SCOPE), before)

    def test_without_a_usable_list_every_file_counts(self) -> None:
        for text in ("raise SystemExit('unreadable copy')\n", "", None):
            with self.subTest(text=text):
                script = self.root / "scripts/backend-image-inputs.py"
                script.unlink(missing_ok=True) if text is None else script.write_text(text)
                self.commit()
                self.assertTrue(self.changes_key("web/app.ts"))
                self.assertIn("images counts every tracked file", self.open().notes[0])

    def test_an_untracked_copy_keeps_every_file_until_its_origin_is_named(self) -> None:
        warning = "backend-image-inputs: the Dockerfile copies .build/inventory"
        self.write(
            "scripts/backend-image-inputs.py",
            f"import sys\n{LIST_SCRIPT}print({warning!r}, file=sys.stderr)\nsys.exit(3)\n",
        )
        self.commit()
        self.assertTrue(self.changes_key("web/app.ts"))
        self.assertIn(".build/inventory", self.open().notes[0])
        named = {"image_inputs": ["scripts/x.sh"]}
        self.assertFalse(self.changes_key("web/app.ts", **named))
        self.assertTrue(self.changes_key("scripts/x.sh", **named))
        self.assertTrue(self.changes_key("web/copied.json", **named))

    def test_a_step_of_the_product_keeps_every_file_until_it_names_its_own(self) -> None:
        self.write("tools/gate.sh", "step_images() {\n  build && scan\n}\n")
        self.commit()
        self.assertTrue(self.changes_key("web/app.ts"))
        self.assertIn("tools/gate.sh replaces step_images", self.open().notes[0])
        self.assertFalse(self.changes_key("web/app.ts", image_inputs=[]))
        self.assertTrue(self.changes_key("web/app.ts", image_inputs=["web/*.ts"]))
        self.assertNotEqual(
            self.key({"BAUKIT_GATE_TOKENS": "web"}, image_inputs=[]), self.key(image_inputs=[])
        )

    def test_the_template_step_reads_no_other_scope(self) -> None:
        script = SCRIPTS / "quality-gate.sh"
        if not script.exists():
            self.skipTest("no quality-gate.sh next to the gate")
        body = results.step_bodies(script.read_text()).get("images", "")
        for name in ("has_token", *(results.SCOPE_VARIABLES - gate_images.STEP_SCOPE)):
            self.assertNotIn(name, body)


if __name__ == "__main__":
    unittest.main()
