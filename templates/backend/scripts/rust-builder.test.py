#!/usr/bin/env python3

import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("rust-builder.sh")
SYSTEM_TOOLS = ("sh", "basename", "dirname", "python3")
PINNED = "1.2.3"
CALLED = '#!/bin/sh\necho "$(basename "$0") $* toolchain=${RUSTUP_TOOLCHAIN:-}"\n'


class RustBuilderTest(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        (self.root / "scripts").mkdir()
        shutil.copy(SCRIPT, self.root / "scripts" / SCRIPT.name)
        self.pin('rust = { version = "1.2.3", components = "clippy" }')
        self.bin = self.root / "bin"
        self.bin.mkdir()
        for tool in SYSTEM_TOOLS:
            found = sys.executable if tool == "python3" else shutil.which(tool)
            self.assertIsNotNone(found, tool)
            (self.bin / tool).symlink_to(found)
        self.tool("cargo", CALLED)

    def pin(self, line: str) -> None:
        (self.root / "mise.toml").write_text(f"[tools]\n{line}\n")

    def tool(self, name: str, script: str) -> None:
        path = self.bin / name
        path.write_text(script)
        path.chmod(0o755)

    def rustc(self, version: str) -> None:
        self.tool("rustc", f'#!/bin/sh\necho "rustc {version} (0123456 2026-01-01)"\n')

    def build(self) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["sh", "scripts/rust-builder.sh", "test", "--workspace"],
            cwd=self.root,
            env={"PATH": str(self.bin)},
            capture_output=True,
            text=True,
            check=False,
        )

    def assert_built(self, stdout: str, stderr: str) -> None:
        result = self.build()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), stdout)
        self.assertEqual(result.stderr.strip(), stderr)

    def test_the_pinned_compiler_on_the_path_runs_cargo_directly(self) -> None:
        self.rustc(PINNED)
        self.tool("mise", CALLED)
        self.assert_built(
            "cargo test --workspace toolchain=", "rust-builder: cargo with Rust 1.2.3"
        )

    def test_another_compiler_on_the_path_goes_through_mise(self) -> None:
        self.rustc("1.2.30")
        self.tool("mise", CALLED)
        self.assert_built(
            "mise exec rust@1.2.3 -- cargo test --workspace toolchain=",
            "rust-builder: cargo with Rust 1.2.3 through mise",
        )

    def test_without_mise_rustup_selects_the_pinned_toolchain(self) -> None:
        self.pin(f'rust = "{PINNED}"')
        self.rustc("1.0.0")
        self.tool("rustup", CALLED)
        self.assert_built(
            "cargo test --workspace toolchain=1.2.3",
            "rust-builder: cargo with Rust 1.2.3 through rustup",
        )

    def test_without_a_way_to_the_pinned_compiler_nothing_builds(self) -> None:
        self.rustc("1.0.0")
        result = self.build()
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        self.assertIn("mise.toml pins Rust 1.2.3, found 'rustc 1.0.0", result.stderr)


if __name__ == "__main__":
    unittest.main()
