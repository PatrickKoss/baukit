"""A model or an SMT check catches its mutant only with a violated property."""

from __future__ import annotations

import contextlib
import io
import os
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from process_runner import run_process
from proof_artifacts import EGRESS_POLICY, EGRESS_TABLES
from test_verification_scripts import load

proof_mutants = load("proof-mutants")

ROOT = Path(__file__).resolve().parents[1]
SMT = "deploy/platform/lint/policy-smt"
FAKE_JAVA = """#!/bin/sh
config=""
prev=""
for arg in "$@"; do
  [ "$prev" = -config ] && config=$arg
  prev=$arg
done
if grep -q '^Next == broken' Lease.tla && [ "$config" = "$FAKE_CONFIG" ]; then
  printf '%s\\n' "$FAKE_TEXT"
  [ -z "$FAKE_HANG" ] || exec sleep 60
  exit "$FAKE_STATUS"
fi
echo "Model checking completed. No error has been found."
"""
FAKE_CARGO = f"""#!/bin/sh
[ "$BAUKIT_UPDATE_FIXTURES" = 1 ] || exit 1
grep -v '^//' {EGRESS_POLICY} > {EGRESS_TABLES}
"""
MODEL = """---- MODULE Lease ----
\\* M-01: one lease.
\\* Guards: models/Lease
\\* Mutant: models/Lease/Lease.tla: `guarded` -> `broken`{suffix}
VARIABLES held
Next == guarded
====
"""
CHECK = '''"""Prove the policy.

S-01: policy.
Guards: policy.txt
Mutant: policy.txt: `closed` -> `{new}`
"""
import sys
from pathlib import Path

policy = Path("policy.txt").read_text().strip()
if policy == "closed":
    sys.exit(0)
print(policy, file=sys.stderr)
sys.exit(1)
'''
EGRESS_CHECK = f'''"""Prove the egress policy.

S-02: egress.
Guards: {EGRESS_POLICY}
Mutant: {EGRESS_POLICY}: `{{old}}` -> ``
"""
import sys
from pathlib import Path

if "shared" not in Path("{EGRESS_TABLES}").read_text():
    sys.exit("egress-smt: sat public-only: 100.64.0.1")
'''
UNSAFE = "Error: Invariant Safe is violated."


class ArtifactMutantsTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve() / "repo"
        self.bin = self.root.with_name("bin")
        self.write(".gitignore", "target\n")
        self.write("rust/Cargo.toml", "[workspace]\n")
        self.write("tla2tools", "")
        self.executable("java", FAKE_JAVA)
        self.executable("cargo", FAKE_CARGO)
        self.git("init", "--quiet")

    def executable(self, name: str, body: str) -> None:
        self.bin.mkdir(exist_ok=True)
        (self.bin / name).write_text(body, encoding="utf-8")
        (self.bin / name).chmod(0o755)

    def git(self, *args: str) -> None:
        run_process(["git", "-C", str(self.root), *args], check=True, capture_output=True)

    def commit(self) -> None:
        self.git("add", ".")
        identity = ["-c", "user.name=test", "-c", "user.email=test@example.com"]
        self.git(*identity, "commit", "--quiet", "--no-gpg-sign", "-m", "base")

    def write(self, name: str, text: str) -> None:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def write_model(self, suffix: str = "") -> None:
        (self.root / "models").mkdir(exist_ok=True)
        shutil.copy(ROOT / "models/check.sh", self.root / "models/check.sh")
        self.write("models/Lease/Lease.tla", MODEL.format(suffix=suffix))
        self.write("models/Lease/Lease.cfg", "INVARIANT Safe\n")
        self.write("models/Lease/Lease_two_fixed.cfg", "INVARIANT Safe\n")

    def run_main(self, *args: str, **fake: str) -> tuple[int, str]:
        environment = {
            "PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}",
            "TLA2TOOLS_JAR": str(self.root / "tla2tools"),
            "FAKE_CONFIG": "Lease.cfg",
            "FAKE_TEXT": UNSAFE,
            "FAKE_STATUS": "12",
            "FAKE_HANG": "",
            **fake,
        }
        output = io.StringIO()
        with contextlib.redirect_stdout(output), mock.patch.dict(os.environ, environment):
            status = proof_mutants.main([*args, "--root", str(self.root / "rust")])
        return status, output.getvalue()

    def test_a_violated_property_catches_a_model_mutant(self) -> None:
        self.write_model()
        for text, status in (
            (UNSAFE, "12"),
            ("Error: Action property Safe is violated.", "13"),
            ("Error: Temporal property Safe was violated.", "13"),
            ("Error: Temporal properties were violated.", "13"),
        ):
            with self.subTest(text):
                result, output = self.run_main(FAKE_TEXT=text, FAKE_STATUS=status)
                self.assertEqual(result, 0, output)
                violation = text.removeprefix("Error: ").removesuffix(".")
                self.assertRegex(output, rf"caught M-01 Lease/Lease\.cfg .*: {violation}")

    def test_a_model_that_stops_for_another_reason_catches_nothing(self) -> None:
        self.write_model()
        for text, status in (
            ("Error: Deadlock reached.", "11"),
            ("Error: Parsing or semantic analysis failed.", "150"),
            (UNSAFE + "\nError: Java ran out of memory.", "255"),
        ):
            with self.subTest(text):
                result, output = self.run_main(FAKE_TEXT=text, FAKE_STATUS=status)
                self.assertEqual(result, 1)
                self.assertIn("ERROR M-01 Lease/Lease.cfg", output)
                self.assertNotIn("caught", output)

        result, output = self.run_main("--timeout", "3", FAKE_HANG="1")
        self.assertEqual(result, 1)
        self.assertIn("timed out", output)

    def test_a_mutant_runs_against_the_config_it_names(self) -> None:
        self.write_model()
        result, output = self.run_main(FAKE_CONFIG="Lease_two_fixed.cfg")
        self.assertEqual(result, 1)
        self.assertIn("SURVIVED M-01 Lease/Lease.cfg", output)

        self.write_model(" with Lease_two_fixed")
        result, output = self.run_main(FAKE_CONFIG="Lease_two_fixed.cfg")
        self.assertEqual(result, 0, output)
        self.assertIn("caught M-01 Lease/Lease_two_fixed.cfg", output)

    def test_only_a_counterexample_catches_a_policy_mutant(self) -> None:
        self.write("policy.txt", "closed\n")
        for answer, status, expected in (
            ("policy-smt: sat tenant-escalation: a Role", 0, "caught S-01"),
            ("policy-smt: sat policy-pin: policy.txt changed", 1, "ERROR S-01"),
            ("ModuleNotFoundError: No module named z3", 1, "ERROR S-01"),
        ):
            with self.subTest(answer):
                self.write(f"{SMT}/check.py", CHECK.format(new=answer))
                result, output = self.run_main()
                self.assertEqual(result, status, output)
                self.assertIn(expected, output)

    def test_an_egress_mutant_reaches_the_check_through_the_exported_tables(self) -> None:
        self.write(EGRESS_POLICY, "// a comment\nshared\n")
        self.write(EGRESS_TABLES, "shared\n")
        for old, status, expected in (
            ("shared", 0, "caught S-02"),
            ("a comment", 1, "does not change the exported egress tables"),
        ):
            with self.subTest(old):
                self.write(f"{SMT}/egress.py", EGRESS_CHECK.format(old=old))
                result, output = self.run_main()
                self.assertEqual(result, status, output)
                self.assertIn(expected, output)

    def test_changed_since_selects_a_model_by_its_directory(self) -> None:
        self.write_model()
        self.write("policy.txt", "closed\n")
        self.write(f"{SMT}/check.py", CHECK.format(new="policy-smt: sat escalation: a Role"))
        self.commit()
        self.assertIn("0 proofs", self.run_main("--changed-since", "HEAD")[1])

        self.write("models/Lease/Lease.cfg", "INVARIANT Safe\n\n")
        output = self.run_main("--changed-since", "HEAD")[1]
        self.assertIn("caught M-01", output)
        self.assertNotIn("S-01", output)

        self.git("checkout", "--quiet", ".")
        self.write("policy.txt", "closed\n\n")
        output = self.run_main("--changed-since", "HEAD")[1]
        self.assertIn("caught S-01", output)
        self.assertNotIn("M-01", output)


if __name__ == "__main__":
    unittest.main()
