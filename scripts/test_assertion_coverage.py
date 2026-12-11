from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "assertion-coverage.py"
SPEC = importlib.util.spec_from_file_location("assertion_coverage", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
coverage = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = coverage
SPEC.loader.exec_module(coverage)

SOURCE = textwrap.dedent(
    """\
    //! `sometimes!(x, "doc.example")` in a doc comment declares nothing.
    fn claim(attempt: u32, name: &str) {
        always!(attempt > 0, "jobs.attempt_positive");
        sometimes!(
            matches!(name, "a, b" | "c"),
            "jobs.named",
            { attempt: attempt }
        );
        reachable!("jobs.claimed");
        // reachable!("jobs.commented_out");
        unreachable!("jobs.double_lease");
    }

    #[cfg(test)]
    mod tests {
        fn only_in_tests() { sometimes!(false, "jobs.test_only"); }
    }
    """
)


def record(kind: str, id_: str, passed: bool) -> str:
    return json.dumps({"kind": kind, "id": id_, "passed": passed, "file": "src/lib.rs", "line": 3})


class AssertionCoverageTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        source = self.root / "rust/crates/baukit-jobs/src/lease.rs"
        source.parent.mkdir(parents=True)
        source.write_text(SOURCE, encoding="utf-8")
        other = self.root / "rust/crates/baukit-sync/src/lib.rs"
        other.parent.mkdir(parents=True)
        other.write_text('fn pull() { reachable!("sync.pulled"); }\n', encoding="utf-8")
        self.output = self.root / "out"
        self.output.mkdir()

    def write(self, name: str, *lines: str) -> None:
        (self.output / name).write_text("\n".join(lines) + "\n", encoding="utf-8")

    def run_main(self, *arguments: str) -> tuple[int, str]:
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), contextlib.redirect_stdout(io.StringIO()):
            status = coverage.main([str(self.output), "--root", str(self.root), *arguments])
        return status, stderr.getvalue()

    def test_finds_only_sometimes_and_reachable_declarations_in_code(self) -> None:
        declared = coverage.declarations(self.root, ["baukit-jobs"])
        self.assertEqual(
            [(item.kind, item.id, item.location) for item in declared],
            [
                ("sometimes", "jobs.named", "rust/crates/baukit-jobs/src/lease.rs:4"),
                ("reachable", "jobs.claimed", "rust/crates/baukit-jobs/src/lease.rs:9"),
            ],
        )

    def test_passes_when_each_declaration_held_in_some_process(self) -> None:
        self.write("assertions-1.jsonl", record("sometimes", "jobs.named", False))
        self.write(
            "assertions-2.jsonl",
            record("sometimes", "jobs.named", True),
            record("reachable", "jobs.claimed", True),
            record("reachable", "sync.pulled", True),
            record("always", "jobs.attempt_positive", True),
        )
        self.assertEqual(self.run_main(), (0, ""))

    def test_fails_on_a_sometimes_that_never_held_and_a_reachable_never_reached(self) -> None:
        self.write(
            "assertions-1.jsonl",
            record("sometimes", "jobs.named", False),
            record("reachable", "sync.pulled", True),
        )
        status, errors = self.run_main()
        self.assertEqual(status, 1)
        self.assertIn('sometimes!("jobs.named") at rust/crates/baukit-jobs/src/lease.rs:4', errors)
        self.assertIn('reachable!("jobs.claimed")', errors)
        self.assertNotIn("sync.pulled", errors)

    def test_leaves_always_and_unreachable_failures_to_the_tests(self) -> None:
        self.write(
            "assertions-1.jsonl",
            record("sometimes", "jobs.named", True),
            record("reachable", "jobs.claimed", True),
            record("reachable", "sync.pulled", True),
            record("always", "jobs.attempt_positive", False),
            record("unreachable", "jobs.double_lease", False),
        )
        self.assertEqual(self.run_main(), (0, ""))

    def test_package_limits_the_declarations_to_the_tested_crates(self) -> None:
        self.write("assertions-1.jsonl", record("reachable", "sync.pulled", True))
        self.assertEqual(self.run_main("--package", "baukit-sync"), (0, ""))

    def test_fails_without_output_when_something_is_declared(self) -> None:
        self.output.rmdir()
        status, errors = self.run_main()
        self.assertEqual(status, 1)
        self.assertIn("run rust-tests first", errors)


if __name__ == "__main__":
    unittest.main()
