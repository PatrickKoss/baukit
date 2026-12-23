import re
import tempfile
import tomllib
import unittest
from pathlib import Path

from process_runner import run_process
from test_strict_gate_helpers import COUNT_STUBS, gate_function

ROOT = Path(__file__).resolve().parents[1]
GATE = ROOT / "templates/common/__strict__/scripts/quality-gate.sh"
FUNCTIONS = (
    "kani_crates",
    "use_kani",
    "verify_kani_crate",
    "step_kani",
    "step_proof_mutants",
)
HARNESS = "#[cfg(kani)]\nmod proofs {\n    #[kani::proof]\n    fn bounded() {}\n}\n"
# `install` creates the binary. `kani -p` verifies `bounded` and reaches KANI_COVERED covers.
FAKE_CARGO = """#!/bin/sh
printf '%s\\n' "$*" >> "$CARGO_LOG"
if [ "$1" = install ]; then
  while [ "$1" != --root ]; do shift; done
  mkdir -p "$2/bin"
  printf '#!/bin/sh\\n' > "$2/bin/cargo-kani"
  chmod +x "$2/bin/cargo-kani"
fi
if [ "$2" = -p ] && [ "$KANI_COVERED" != none ]; then
  echo "Checking harness proofs::bounded..."
  echo " ** $KANI_COVERED of 1 cover properties satisfied"
  echo "VERIFICATION:- SUCCESSFUL"
  exit "${KANI_STATUS:-0}"
fi
"""


def pinned_version():
    return re.search(r"^kani_version=(\S+)$", GATE.read_text(), re.M).group(1)


class StrictKaniStepTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        (self.root / "bin").mkdir()
        cargo = self.root / "bin/cargo"
        cargo.write_text(FAKE_CARGO)
        cargo.chmod(0o755)

    def write_crate(self, name, text):
        source = self.root / f"backend/crates/{name}/src/lib.rs"
        source.parent.mkdir(parents=True)
        source.write_text(text)

    def run_step(self, step="step_kani", covered="1", **env):
        functions = "".join(map(gate_function, FUNCTIONS))
        script = (
            f"set -eu\nrepository_root={self.root}\nkani_version={pinned_version()}\n"
            f"gate_mode=${{BAUKIT_GATE_MODE:-full}}\n"
            f"use_baukit_root() {{ baukit_root={ROOT}; }}\n{COUNT_STUBS}{functions}{step}"
        )
        result = run_process(
            ["sh", "-c", script],
            capture_output=True,
            text=True,
            check=False,
            cwd=self.root,
            env={
                "PATH": f"{self.root}/bin:/usr/bin:/bin",
                "HOME": str(self.root),
                "PYTHONDONTWRITEBYTECODE": "1",
                "CARGO_LOG": str(self.root / "cargo.log"),
                "KANI_COVERED": covered,
                **env,
            },
        )
        log = self.root / "cargo.log"
        return result, log.read_text().splitlines() if log.exists() else []

    def test_without_a_harness_no_step_runs_or_installs_anything(self):
        self.write_crate("shop-domain", "pub fn page() {}\n")
        for step in ("step_kani", "step_proof_mutants"):
            result, calls = self.run_step(step)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(calls, [])
            self.assertFalse((self.root / ".tools").exists())

    def test_the_first_run_installs_the_pinned_kani_once(self):
        self.write_crate("shop-domain", HARNESS)
        for _ in range(2):
            result, calls = self.run_step()
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        installs = [call for call in calls if call.startswith("install ")]
        self.assertEqual(len(installs), 1, calls)
        self.assertIn(f"--version {pinned_version()} kani-verifier", installs[0])
        self.assertEqual((self.root / ".tools/.gitignore").read_text(), "*\n")
        self.assertIn("kani -p shop-domain -Z unstable-options --harness-timeout 60s", calls)

    def test_an_affected_run_verifies_only_changed_crates(self):
        self.write_crate("shop-domain", HARNESS)
        self.write_crate("shop-api", HARNESS)
        affected = {"BAUKIT_GATE_MODE": "affected", "BAUKIT_GATE_RUST_PACKAGES": "shop-api"}
        result, calls = self.run_step(**affected)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual([call.split()[2] for call in calls if " -p " in call], ["shop-api"])

    def test_an_affected_run_verifies_every_crate_when_the_whole_workspace_changed(self):
        self.write_crate("shop-domain", HARNESS)
        self.write_crate("shop-api", HARNESS)
        affected = {"BAUKIT_GATE_MODE": "affected"}
        _, calls = self.run_step(**affected, BAUKIT_GATE_RUST_PACKAGES="none")
        self.assertEqual(calls, [])
        for tokens in ("backend:deps kani", "kani rust-tests", ""):
            with self.subTest(tokens=tokens):
                scope = {**affected, "BAUKIT_GATE_TOKENS": tokens}
                result, calls = self.run_step(**scope, BAUKIT_GATE_RUST_PACKAGES="all")
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                verified = {call.split()[2] for call in calls if " -p " in call}
                self.assertEqual(verified, {"shop-api", "shop-domain"})
                (self.root / "cargo.log").unlink()

    def test_a_harness_that_kani_skipped_or_verified_vacuously_fails(self):
        self.write_crate("shop-domain", HARNESS)
        for covered, error in (("none", "did not run it"), ("0", "only 0 of 1")):
            result, _ = self.run_step(covered=covered)
            self.assertEqual(result.returncode, 1, result.stdout)
            self.assertIn(f"shop-domain: bounded: {error}", result.stderr.replace("Kani ", ""))

    def test_a_failing_kani_fails_the_step_and_shows_its_output(self):
        self.write_crate("shop-domain", HARNESS)
        result, _ = self.run_step(KANI_STATUS="101")
        self.assertEqual(result.returncode, 101, result.stdout + result.stderr)
        self.assertIn("Checking harness proofs::bounded", result.stdout)

    def test_products_pin_the_kani_version_baukit_uses(self):
        tools = tomllib.loads((ROOT / "mise.toml").read_text())["tools"]
        self.assertEqual(pinned_version(), tools["cargo:kani-verifier"]["version"])


if __name__ == "__main__":
    unittest.main()
