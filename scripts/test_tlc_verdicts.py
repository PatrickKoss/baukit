"""TLC's text only counts as a verdict when its exit status says the same."""

import os
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from test_verification_scripts import load

proof_mutants = load("proof-mutants")

ROOT = Path(__file__).resolve().parents[1]
MODELS = ROOT / "models"

FAKE_JAVA = """#!/bin/sh
manifest=""
prev=""
for arg in "$@"; do
  [ "$prev" = --manifest ] && manifest=$arg
  prev=$arg
done
if [ -z "$manifest" ]; then
  cat "$FAKE_OUTPUT"
  exit "$FAKE_STATUS"
fi
while IFS='\t' read -r _ _ _ _ _ _ log result _; do
  mkdir -p "$(dirname "$log")"
  cat "$FAKE_OUTPUT" > "$log"
  printf '%s\\t1\\n' "$FAKE_STATUS" > "$result"
done < "$manifest"
"""

FAKE_JAVAC = """#!/bin/sh
prev=""
for arg in "$@"; do
  [ "$prev" = -d ] && : > "$arg/TraceBatchRunner.class"
  prev=$arg
done
"""

NO_ERROR = "Model checking completed. No error has been found.\n"
CURSOR = '<<"trace cursor", 2>>\n'
SCHEMA_ERROR = '"trace schema error 1: unknown state keys"\n'
EARLIER_MISMATCH = '"trace mismatch 1: x is 5 in the trace, the model expects 1"\n'
MISMATCH = '"trace mismatch 2: x is \\"b\\" in the trace, the model expects 2"\n'
INCOMPLETE = "Error: Invariant TraceIncomplete is violated.\n"
UNSAFE = "Error: Invariant Safe is violated.\n"
UNLIVE = "Error: Temporal property Live was violated.\n"
OUT_OF_MEMORY = "Error: Java ran out of memory.\n"

SUCCESS = 0
JAVA_FAILURE = 1
ASSUMPTION_FALSE = 10
SAFETY_VIOLATION = 12
LIVENESS_VIOLATION = 13
SPEC_PARSE_ERROR = 150
CRASH = 255


def write_executable(path: Path, body: str) -> None:
    path.write_text(body, encoding="utf-8")
    path.chmod(0o755)


class TlcVerdictTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.models = self.root / "models"
        shutil.copytree(MODELS / "smoke/Counter", self.models / "Counter")
        shutil.copytree(MODELS / "tools", self.models / "tools")
        for script in ("check.sh", "trace-check.sh"):
            shutil.copy(MODELS / script, self.models / script)
        (self.root / "scripts").mkdir()
        shutil.copy(ROOT / "scripts/trace_to_tla.py", self.root / "scripts")
        self.bin = self.root / "bin"
        self.bin.mkdir()
        write_executable(self.bin / "java", FAKE_JAVA)
        write_executable(self.bin / "javac", FAKE_JAVAC)
        (self.root / "tla2tools").write_text("", encoding="utf-8")

    def run_script(self, script: str, *args: str, output: str, status: int, **env: str):
        (self.root / "output").write_text(output, encoding="utf-8")
        return run_process(
            ["sh", str(self.models / script), *args],
            capture_output=True,
            text=True,
            timeout=30,
            env={
                "PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}",
                "TLA2TOOLS_JAR": str(self.root / "tla2tools"),
                "TRACE_CHECK_CACHE_DIR": str(self.root / "classes"),
                "FAKE_OUTPUT": str(self.root / "output"),
                "FAKE_STATUS": str(status),
                **env,
            },
        )

    def check_model(self, config: str, output: str, status: int):
        model = self.models / "Alpha"
        shutil.rmtree(model, ignore_errors=True)
        model.mkdir()
        (model / "Alpha.tla").write_text("---- MODULE Alpha ----\n====\n", encoding="utf-8")
        (model / "Alpha.cfg").write_text("INVARIANT Safe\n", encoding="utf-8")
        (model / config).write_text("INVARIANT Safe\n", encoding="utf-8")
        result = self.run_script("check.sh", "Alpha", output=output, status=status)
        return next(row for row in result.stdout.splitlines() if f"Alpha/{config}" in row)

    def check_trace(self, output: str, status: int, batch: str):
        trace = self.models / "Counter/traces/counts_after_reset.ndjson"
        return self.run_script(
            "trace-check.sh", str(trace), output=output, status=status, TRACE_CHECK_BATCH=batch
        )

    def test_model_passes_only_when_tlc_exits_successfully(self) -> None:
        self.assertTrue(self.check_model("Alpha.cfg", NO_ERROR, SUCCESS).startswith("ok"))
        for status in (JAVA_FAILURE, ASSUMPTION_FALSE, SPEC_PARSE_ERROR, CRASH):
            with self.subTest(status=status):
                row = self.check_model("Alpha.cfg", NO_ERROR + OUT_OF_MEMORY, status)
                self.assertTrue(row.startswith("FAIL"), row)
                self.assertIn(f"TLC exited {status}", row)

    def test_expected_violation_needs_a_violation_status(self) -> None:
        config = "Alpha_current.cfg"
        for output, status in ((UNSAFE, SAFETY_VIOLATION), (UNLIVE, LIVENESS_VIOLATION)):
            with self.subTest(status=status):
                self.assertTrue(self.check_model(config, output, status).startswith("ok"))
        for status in (SUCCESS, JAVA_FAILURE, ASSUMPTION_FALSE, SPEC_PARSE_ERROR, CRASH):
            with self.subTest(status=status):
                row = self.check_model(config, UNSAFE + OUT_OF_MEMORY, status)
                self.assertTrue(row.startswith("FAIL"), row)

    def test_trace_verdict_needs_the_matching_status(self) -> None:
        cases = (
            (INCOMPLETE, SAFETY_VIOLATION, "(accepted)"),
            (NO_ERROR + CURSOR, SUCCESS, "got rejected at line 2\n"),
            (EARLIER_MISMATCH + CURSOR + NO_ERROR, SUCCESS, "got rejected at line 2\n"),
            (
                EARLIER_MISMATCH + CURSOR + MISMATCH + NO_ERROR,
                SUCCESS,
                'got rejected at line 2: x is "b" in the trace, the model expects 2\n',
            ),
            (CURSOR + MISMATCH + INCOMPLETE, SAFETY_VIOLATION, "(accepted)"),
            (SCHEMA_ERROR, ASSUMPTION_FALSE, "got invalid at line 1"),
            (INCOMPLETE + OUT_OF_MEMORY, CRASH, "got error"),
            (INCOMPLETE, JAVA_FAILURE, "got error"),
            (CURSOR + NO_ERROR, CRASH, "got error"),
            (CURSOR + OUT_OF_MEMORY, SUCCESS, "got error"),
            (SCHEMA_ERROR + OUT_OF_MEMORY, CRASH, "got error"),
            ("", SPEC_PARSE_ERROR, "got error"),
        )
        for batch in ("1", "0"):
            for output, status, expected in cases:
                with self.subTest(batch=batch, output=output, status=status):
                    result = self.check_trace(output, status, batch)
                    self.assertIn(expected, result.stdout, result.stderr)
                    self.assertEqual(
                        bool(proof_mutants.REJECTED_TRACE.search(result.stdout)),
                        "at line" in expected,
                        result.stdout,
                    )

    def test_output_names_the_fallback_and_its_reason(self) -> None:
        batch = self.check_trace(INCOMPLETE, SAFETY_VIOLATION, "1")
        self.assertNotIn("note", batch.stdout)

        switched_off = self.check_trace(INCOMPLETE, SAFETY_VIOLATION, "0")
        self.assertIn("note  the batch runner is off", switched_off.stdout)
        self.assertIn("TRACE_CHECK_BATCH=0", switched_off.stdout)

        shutil.rmtree(self.models / "tools")
        missing = self.check_trace(INCOMPLETE, SAFETY_VIOLATION, "1")
        self.assertIn("TraceBatchRunner.java is missing", missing.stdout)


if __name__ == "__main__":
    unittest.main()
