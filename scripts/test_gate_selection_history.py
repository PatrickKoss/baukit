import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).resolve().with_name("gate-selection-history.py")
spec = importlib.util.spec_from_file_location("gate_selection_history", SCRIPT)
assert spec is not None and spec.loader is not None
history = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = history
spec.loader.exec_module(history)

GATE = history.load_gate()
STEPS = GATE.parse_steps("lint fast - always -\nfuzz fuzz - selected -\nunit rust - selected -\n")
SETTINGS = {"quality": {"affected": {"rust/**": ["rust"], "scripts/fuzz.sh": ["fuzz"]}}}


def evaluate(*changed):
    return history.evaluate(
        GATE, STEPS, SETTINGS, history.Merge("a" * 40, "subject", list(changed))
    )


class EvaluateTests(unittest.TestCase):
    def test_mapped_change_selects_its_steps(self):
        result = evaluate("rust/src/lib.rs", "scripts/fuzz.sh")
        self.assertFalse(result.full)
        self.assertEqual(result.steps, 2)
        self.assertEqual(result.causes, ())

    def test_every_escalating_file_is_a_cause(self):
        result = evaluate("rust/src/lib.rs", "scripts/ci-gate.sh", "Makefile", "x.txt")
        self.assertTrue(result.full)
        self.assertEqual(
            result.causes,
            (
                "matches no quality.affected glob",
                "matches shared path Makefile",
                "matches shared path scripts/**",
            ),
        )


class ChangedFilesTests(unittest.TestCase):
    def test_a_moved_file_counts_at_both_paths(self):
        with (
            tempfile.TemporaryDirectory() as directory,
            mock.patch.object(history, "ROOT", Path(directory)),
        ):
            history.git("init", "-q")
            history.git("config", "user.name", "t")
            history.git("config", "user.email", "t@example.invalid")
            (Path(directory) / "rust").mkdir()
            (Path(directory) / "rust/lib.rs").write_text("pub fn moved() {}\n")
            history.git("add", "-A")
            history.git("commit", "-qm", "base")
            history.git("mv", "rust/lib.rs", "lib.rs")
            history.git("commit", "-qm", "move")
            self.assertEqual(history.changed_files("HEAD"), ["lib.rs", "rust/lib.rs"])


class ReportTests(unittest.TestCase):
    def test_report_prints_the_rate_and_causes(self):
        results = [evaluate("scripts/ci-gate.sh"), evaluate("rust/a.rs"), evaluate("Makefile")]
        lines = history.report(results, verbose=False)
        self.assertEqual(lines[:2], ["merges: 3", "full gate: 2 (67%)"])
        self.assertIn("     1  matches shared path scripts/**", lines)
        self.assertNotIn("merges:", lines)

    def test_verbose_report_lists_each_merge(self):
        lines = history.report([evaluate("rust/a.rs")], verbose=True)
        self.assertEqual(lines[-1], "  aaaaaaaaaa  1 selected  subject")

    def test_empty_history_reports_zero(self):
        self.assertEqual(history.report([], verbose=False), ["merges: 0", "full gate: 0 (0%)"])


if __name__ == "__main__":
    unittest.main()
