from __future__ import annotations

import contextlib
import io
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import proof_kani
from process_runner import run_process
from proof_headers import Mutant
from test_verification_scripts import load

proof_mutants = load("proof-mutants")

MANIFEST = '[package]\nname = "demo"\nedition = "2024"\n[workspace]\n'
KERNEL = """
pub fn admit(left: u64, cost: u64) -> bool {
    cost <= left
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P-01: admission.
    /// Guards: demo::admit
    /// Mutant: crates/demo/src/lib.rs: `cost <= left` -> `MUTANT`
    #[test]
    fn admits() {
        BODY
    }
}
"""
EXACT = "assert!(admit(1, 1));"
TRACE = """
        let dir = std::env::var("BAUKIT_TRACE_DIR").unwrap() + "/Demo";
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir + "/t.ndjson", admit(1, 1).to_string()).unwrap();
"""
TRACE_CHECK = """
grep -q true "$1/t.ndjson" && exit 0
echo "FAIL  Demo/t.ndjson: expected accepted, got rejected at line 1REASON"
exit 1
"""


class ProofMutantsTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.workspace = "rust"
        self.write(".gitignore", "target\n")
        self.write("models/trace-check.sh", TRACE_CHECK.replace("REASON", ""))
        self.git("init", "--quiet")

    def git(self, *args: str) -> None:
        run_process(["git", "-C", str(self.root), *args], check=True, capture_output=True)

    def write(self, name: str, text: str) -> None:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def run_main(self, *args: str) -> tuple[int, str]:
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = proof_mutants.main([*args, "--root", str(self.root / self.workspace)])
        return status, output.getvalue()

    def run_kernel(self, mutant: str, body: str, *args: str) -> tuple[int, str]:
        source = KERNEL.replace("MUTANT", mutant).replace("BODY", body)
        crate = f"{self.workspace}/crates/demo"
        self.write(f"{crate}/Cargo.toml", MANIFEST)
        self.write(f"{crate}/src/lib.rs", source)
        result = self.run_main(*args)
        unchanged = (self.root / crate / "src/lib.rs").read_text(encoding="utf-8")
        self.assertEqual(unchanged, source)
        return result

    def test_a_mutant_is_caught_and_a_weakened_proof_fails(self) -> None:
        status, output = self.run_kernel("cost < left", EXACT)
        self.assertEqual(status, 0, output)
        self.assertIn("caught P-01 admits", output)

        status, output = self.run_kernel("cost < left", "admit(1, 1);")
        self.assertEqual(status, 1)
        self.assertIn("SURVIVED P-01 admits", output)

    def test_a_run_without_a_verdict_is_an_error(self) -> None:
        cases = [
            ("cost <= missing", EXACT, "does not compile"),
            ("cost < left", "assert!(!admit(1, 1));", "fails without a mutant"),
            ("cost < left", "if !admit(1, 1) { std::process::abort() }", "no test result"),
            ("{ while cost == left {} true }", EXACT, "timed out"),
        ]
        for mutant, body, expected in cases:
            with self.subTest(expected):
                timeout = "5" if expected == "timed out" else "300"
                status, output = self.run_kernel(mutant, body, "--timeout", timeout)
                self.assertEqual(status, 1)
                self.assertIn(expected, output)
                self.assertNotIn("caught", output)

    def test_a_file_changed_right_after_a_build_is_newer_than_the_build(self) -> None:
        self.write("rust/src/lib.rs", "left")
        copy = proof_mutants.ScratchCopy(self.root / "rust", self.root / "work")
        source = copy.workspace / "src/lib.rs"
        build = self.root / "build"
        copy.restore()
        for _ in range(100):
            for change in (
                lambda: copy.apply(source, Mutant("src/lib.rs", "left", "right"), 0),
                copy.restore,
            ):
                build.write_text("")
                change()
                self.assertGreater(source.stat().st_mtime_ns, build.stat().st_mtime_ns)

    def test_a_rejected_trace_fails_the_proof(self) -> None:
        for reason in ("", ": role is member in the trace, the model expects none"):
            with self.subTest(reason=reason):
                self.write("models/trace-check.sh", TRACE_CHECK.replace("REASON", reason))
                status, output = self.run_kernel("cost < left", TRACE)

                self.assertEqual(status, 0, output)
                self.assertIn(f"got rejected at line 1{reason}\n", output)

    def test_changed_since_selects_proofs_of_changed_files(self) -> None:
        self.run_kernel("cost < left", EXACT, "P-01")
        self.git("add", ".")
        identity = ["-c", "user.name=test", "-c", "user.email=test@example.com"]
        self.git(*identity, "commit", "--quiet", "--no-gpg-sign", "-m", "base")

        self.write("unrelated.txt", "")
        self.assertIn("0 proofs", self.run_main("--changed-since", "HEAD")[1])
        status, output = self.run_kernel("cost == 0", EXACT, "--changed-since", "HEAD")
        self.assertEqual(status, 0, output)
        self.assertIn("1 proofs", output)

    def test_the_workspace_can_be_any_directory(self) -> None:
        for workspace in ("backend", "."):
            with self.subTest(workspace):
                self.workspace = workspace
                status, output = self.run_kernel("cost < left", EXACT)
                self.assertEqual(status, 0, output)
                self.assertIn("caught P-01 admits", output)
                self.assertTrue((self.root / workspace / "target/proof-mutants").is_dir())
                shutil.rmtree(self.root / workspace / "crates")

    def test_a_workspace_that_git_ignores_is_refused(self) -> None:
        self.write(".gitignore", "target\nrust\n")
        for args in ([], ["--changed-since", "HEAD"]):
            with self.subTest(args), self.assertRaisesRegex(SystemExit, "git ignores"):
                self.run_kernel("cost < left", EXACT, *args)

    def test_an_ignored_proof_next_to_a_tracked_one_is_refused(self) -> None:
        self.write(".gitignore", "target\nhidden\n")
        hidden = KERNEL.replace("fn admits", "fn hidden_admits")
        self.write("rust/crates/hidden/src/lib.rs", hidden)
        with self.assertRaisesRegex(SystemExit, "crates/hidden/src/lib.rs hidden_admits") as error:
            self.run_kernel("cost < left", EXACT)
        self.assertNotIn("crates/demo", str(error.exception))

    def test_an_unknown_proof_name_is_refused(self) -> None:
        self.write("rust/Cargo.toml", "[workspace]\n")
        with self.assertRaisesRegex(SystemExit, "no proof is called K-99"):
            self.run_main("K-99")

    def test_cargo_can_clean_the_target_dir_proof_mutants_created(self) -> None:
        self.write("rust/crates/demo/Cargo.toml", MANIFEST)
        self.write("rust/crates/demo/src/lib.rs", "")
        with self.assertRaisesRegex(SystemExit, "no proof is called K-99"):
            self.run_main("K-99")
        manifest = self.root / "rust/crates/demo/Cargo.toml"
        command = ["cargo", "clean", "--manifest-path", str(manifest), "-p", "demo"]
        target = ["--target-dir", str(self.root / "rust/target")]
        result = run_process([*command, *target], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_consolidated_nested_integration_proof_catches_mutant(self) -> None:
        crate = f"{self.workspace}/crates/demo"
        self.write(
            f"{crate}/Cargo.toml",
            '[package]\nname = "demo"\nedition = "2024"\nautotests = false\n'
            '[[test]]\nname = "integration"\npath = "tests/integration.rs"\n'
            "[workspace]\n",
        )
        self.write(
            f"{crate}/src/lib.rs",
            "pub fn admit(left: u64, cost: u64) -> bool { cost <= left }\n",
        )
        self.write(f"{crate}/tests/integration.rs", "mod nested;\n")
        self.write(
            f"{crate}/tests/nested.rs",
            "mod inner {\n"
            "    /// P-02: nested integration proof.\n"
            "    /// Guards: demo::admit\n"
            "    /// Mutant: crates/demo/src/lib.rs: `cost <= left` -> `cost < left`\n"
            "    #[test]\n"
            "    fn nested_admits() {\n"
            "        assert!(demo::admit(1, 1));\n"
            "    }\n"
            "}\n",
        )
        status, output = self.run_main("P-02")
        self.assertEqual(status, 0, output)
        self.assertIn("caught P-02 nested_admits", output)


class KaniLogTest(unittest.TestCase):
    def test_only_a_failed_property_refutes_a_harness(self) -> None:
        log = "Checking harness proofs::admit...\nFailed Checks: {}\nVERIFICATION:- FAILED\n"
        cases = {"assertion failed: left": True, "unwinding assertion loop 0": False}
        for check, refuted in cases.items():
            with self.subTest(check):
                (run,) = proof_kani.parse(log.format(check))
                self.assertEqual((run.refuted, run.verified), (refuted, False))

    def test_consolidated_integration_target_routes_through_integration_binary(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            (crate / "tests").mkdir()
            (crate / "tests/integration.rs").write_text("mod fenced_writes;\n", encoding="utf-8")
            (crate / "Cargo.toml").write_text(
                '[package]\nname = "demo"\nautotests = false\n'
                '[[test]]\nname = "integration"\npath = "tests/integration.rs"\n'
                '[[test]]\nname = "saga_trace"\npath = "tests/saga_trace.rs"\n',
                encoding="utf-8",
            )
            self.assertEqual(
                proof_mutants.integration_test_target(crate, "fenced_writes"),
                (["--test", "integration"], True),
            )
            self.assertEqual(
                proof_mutants.integration_test_target(crate, "saga_trace"),
                (["--test", "saga_trace"], False),
            )

    def test_parse_shard_validates_bounds_and_partitions_cleanly(self) -> None:
        self.assertEqual(proof_mutants.parse_shard("2/4"), (2, 4))
        for bad in ("0/4", "5/4", "2/0", "2", "a/b"):
            with self.subTest(bad), self.assertRaisesRegex(SystemExit, "invalid --shard"):
                proof_mutants.parse_shard(bad)

    def test_workspace_target_flag_reuses_workspace_target_dir(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory) / "target" / "proof-mutants"
            copy = type("FakeCopy", (), {"path": work / "copy"})()
            default_runner = proof_mutants.Runner(copy, work, 30)
            self.assertEqual(default_runner.environment["CARGO_TARGET_DIR"], str(work / "build"))
            with mock.patch.dict("os.environ", {proof_mutants.WORKSPACE_TARGET_VARIABLE: "1"}):
                shared_runner = proof_mutants.Runner(copy, work, 30)
            self.assertEqual(shared_runner.environment["CARGO_TARGET_DIR"], str(work.parent))

    def test_the_copy_joins_the_trusted_folders_of_the_caller(self) -> None:
        copy = type("FakeCopy", (), {"path": Path("/work/copy")})()
        for inherited, expected in (("", "/work/copy"), ("/checkout", "/work/copy:/checkout")):
            with (
                self.subTest(inherited),
                mock.patch.dict("os.environ", {"MISE_TRUSTED_CONFIG_PATHS": inherited}),
            ):
                environment = proof_mutants.Runner(copy, Path("/work"), 30).environment
                self.assertEqual(environment["MISE_TRUSTED_CONFIG_PATHS"], expected)


if __name__ == "__main__":
    unittest.main()
