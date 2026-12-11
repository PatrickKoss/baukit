from __future__ import annotations

import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path

CHECK_PATH = Path(__file__).resolve().parent / "check-example-lockfiles.py"
SPEC = importlib.util.spec_from_file_location("check_example_lockfiles", CHECK_PATH)
assert SPEC is not None and SPEC.loader is not None
check = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = check
SPEC.loader.exec_module(check)

CRATE_MANIFEST = '[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n{deps}'
LIB = "pub fn kernel() {}\n"


def write_crate(directory: Path, name: str, deps: str = "") -> None:
    (directory / "src").mkdir(parents=True)
    (directory / "src/lib.rs").write_text(LIB)
    (directory / "Cargo.toml").write_text(CRATE_MANIFEST.format(name=name, deps=deps))


def lock(*packages: tuple[str, list[str]]) -> str:
    entries = ["version = 4\n"]
    for name, deps in packages:
        entry = f'[[package]]\nname = "{name}"\nversion = "0.1.0"\n'
        if deps:
            entry += "dependencies = [\n" + "".join(f' "{dep}",\n' for dep in deps) + "]\n"
        entries.append(entry)
    return "\n".join(entries)


class StaleCargoLockfilesTest(unittest.TestCase):
    def workspace(self, root: Path) -> Path:
        write_crate(root / "rust/crates/kernel", "kernel")
        write_crate(root / "rust/crates/trace", "trace")
        twin = root / "rust/verus/equivalence"
        write_crate(twin, "twin", '[dependencies]\nkernel = { path = "../../crates/kernel" }\n')
        (twin / "Cargo.toml").write_text((twin / "Cargo.toml").read_text() + "\n[workspace]\n")
        return twin

    def test_current_lockfile_passes(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            twin = self.workspace(root)
            (twin / "Cargo.lock").write_text(lock(("kernel", []), ("twin", ["kernel"])))
            self.assertEqual(check.stale_cargo_lockfiles(root), [])

    def test_new_path_dependency_makes_the_lockfile_stale(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            twin = self.workspace(root)
            (twin / "Cargo.lock").write_text(lock(("kernel", []), ("twin", ["kernel"])))
            kernel = root / "rust/crates/kernel/Cargo.toml"
            kernel.write_text(
                kernel.read_text() + '[dependencies]\ntrace = { path = "../trace" }\n'
            )
            self.assertEqual(
                check.stale_cargo_lockfiles(root), [Path("rust/verus/equivalence/Cargo.lock")]
            )

    def test_example_lockfile_is_checked(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.workspace(root)
            example = root / "examples/minimal-api"
            write_crate(
                example,
                "example",
                '[dependencies]\nkernel = { path = "../../rust/crates/kernel" }\n',
            )
            (example / "Cargo.lock").write_text(lock(("example", ["kernel"]), ("kernel", [])))
            self.assertEqual(check.stale_cargo_lockfiles(root), [])
            kernel = root / "rust/crates/kernel/Cargo.toml"
            kernel.write_text(
                kernel.read_text() + '[dependencies]\ntrace = { path = "../trace" }\n'
            )
            self.assertEqual(
                check.stale_cargo_lockfiles(root),
                [Path("examples/minimal-api/Cargo.lock")],
            )


if __name__ == "__main__":
    unittest.main()
