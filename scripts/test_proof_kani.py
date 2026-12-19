import tempfile
import unittest
from dataclasses import dataclass
from pathlib import Path

import proof_kani
from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
RENDEZVOUS_SECONDS = 10

SINGLE_LOG = """
Checking harness alpha::proofs::first...
VERIFICATION RESULT:
 ** 0 of 4 failed

 ** 1 of 1 cover properties satisfied

VERIFICATION:- SUCCESSFUL
Checking harness alpha::proofs::second...
Failed Checks: assertion failed: x > 0
VERIFICATION:- FAILED
"""

THREADED_INTERLEAVED_LOG = """
Thread 2: Checking harness media_grant::proofs::check_expiry_bounds...
Thread 2:
VERIFICATION RESULT:
 ** 0 of 12 failed

 ** 1 of 1 cover properties satisfied


VERIFICATION:- SUCCESSFUL
Verification Time: 0.04s

Thread 0: Checking harness media_grant::proofs::base64url_anchor_rejects_foreign_bytes...
Thread 1: Checking harness media_grant::proofs::parse_expires_accepts_only_canonical_text...
Thread 1:
VERIFICATION RESULT:
 ** 0 of 441 failed (31 unreachable)

 ** 2 of 2 cover properties satisfied


VERIFICATION:- SUCCESSFUL
Verification Time: 16.7s

Thread 0:
VERIFICATION RESULT:
 ** 0 of 309 failed

 ** 0 of 1 cover properties satisfied


VERIFICATION:- SUCCESSFUL
Verification Time: 12.4s

Manual Harness Summary:
Complete - 3 successfully verified harnesses, 0 failures, 3 total.
"""

FAKE_KANI_CARGO = f"""#!/bin/sh
if [ "$1" = kani ] && [ "$2" = --version ]; then
  echo "cargo-kani 0.68.0"
  exit 0
fi
pkg=""
prev=""
for arg in "$@"; do
  if [ "$prev" = -p ]; then
    pkg=$arg
    prev=""
    continue
  fi
  prev=$arg
done
label=${{pkg:-verus}}
printf '%s\\t%s\\t%s\\n' "$label" "$PWD" "$*" >> "$KANI_CALLS"
: > "$KANI_STATE/$label.started"
for partner in ${{PARTNERS:-}}; do
  [ "$partner" = "$label" ] && continue
  waited=0
  until [ -e "$KANI_STATE/$partner.started" ]; do
    [ "$waited" -ge {RENDEZVOUS_SECONDS} ] && exit 99
    sleep 1
    waited=$((waited + 1))
  done
done
case " ${{SLEEP_LABELS:-}} " in *" $label "*) sleep 30 ;; esac
case " ${{FAIL_EXIT:-}} " in *" $label "*) echo "compile failed"; exit 1 ;; esac
case "$*" in
  *"-j "*)
    if [ "$label" = verus ]; then
      echo "Thread 0: Checking harness bucket::proofs::eq_one..."
      echo "Thread 1: Checking harness hlc::proofs::eq_two..."
      echo "Thread 1:"
      echo " ** 1 of 1 cover properties satisfied"
      echo "VERIFICATION:- SUCCESSFUL"
      echo "Thread 0:"
      echo " ** 2 of 2 cover properties satisfied"
      echo "VERIFICATION:- SUCCESSFUL"
      echo "Manual Harness Summary:"
    else
      covered=1
      case " ${{VACUOUS_LABELS:-}} " in *" $label "*) covered=0 ;; esac
      echo "Thread 0: Checking harness proofs::$(printf '%s' "$label" | tr - _)_ok..."
      echo "Thread 0:"
      echo " ** $covered of 1 cover properties satisfied"
      echo "VERIFICATION:- SUCCESSFUL"
      echo "Manual Harness Summary:"
    fi
    ;;
  *)
    covered=1
    case " ${{VACUOUS_LABELS:-}} " in *" $label "*) covered=0 ;; esac
    if [ "$label" = verus ]; then
      for h in eq_one eq_two; do
        echo "Checking harness proofs::$h..."
        echo " ** $covered of 1 cover properties satisfied"
        echo "VERIFICATION:- SUCCESSFUL"
      done
    else
      echo "Checking harness proofs::$(printf '%s' "$label" | tr - _)_ok..."
      echo " ** $covered of 1 cover properties satisfied"
      echo "VERIFICATION:- SUCCESSFUL"
    fi
    ;;
esac
"""


def write_proof_crate(rust_root: Path, crate: str, harness: str) -> None:
    src = rust_root / "crates" / crate / "src" / "lib.rs"
    src.parent.mkdir(parents=True, exist_ok=True)
    src.write_text(
        f"#[cfg(kani)]\nmod proofs {{\n    #[kani::proof]\n    fn {harness}() {{}}\n}}\n",
        encoding="utf-8",
    )


def write_verus_equivalence(rust_root: Path) -> None:
    src = rust_root / "verus" / "equivalence" / "src" / "lib.rs"
    src.parent.mkdir(parents=True, exist_ok=True)
    src.write_text(
        "#[cfg(kani)]\n"
        "mod proofs {\n"
        "    #[kani::proof]\n"
        "    fn eq_one() {}\n"
        "    #[kani::proof]\n"
        "    fn eq_two() {}\n"
        "}\n",
        encoding="utf-8",
    )


class ProofKaniParseTests(unittest.TestCase):
    def test_parses_single_threaded_output(self):
        runs = {run.name: run for run in proof_kani.parse(SINGLE_LOG)}
        self.assertEqual(set(runs), {"first", "second"})
        self.assertTrue(runs["first"].verified)
        self.assertIsNone(runs["first"].vacuity)
        self.assertFalse(runs["second"].verified)
        self.assertTrue(runs["second"].refuted)

    def test_parses_interleaved_threaded_terse_output(self):
        runs = {run.name: run for run in proof_kani.parse(THREADED_INTERLEAVED_LOG)}
        expected_harnesses = {
            "check_expiry_bounds",
            "base64url_anchor_rejects_foreign_bytes",
            "parse_expires_accepts_only_canonical_text",
        }
        self.assertEqual(set(runs), expected_harnesses)
        self.assertIsNone(runs["check_expiry_bounds"].vacuity)
        self.assertEqual(runs["parse_expires_accepts_only_canonical_text"].covers_reached, 2)
        self.assertEqual(
            runs["base64url_anchor_rejects_foreign_bytes"].vacuity,
            "only 0 of 1 `kani::cover!` reached",
        )
        errors = proof_kani.log_errors(sorted(expected_harnesses), THREADED_INTERLEAVED_LOG)
        self.assertEqual(
            errors,
            ["base64url_anchor_rejects_foreign_bytes: only 0 of 1 `kani::cover!` reached"],
        )

    def test_worker_split_stays_within_total_budget(self):
        for total in (1, 2, 3, 4, 6, 8, 12, 16):
            for crates in (1, 2, 5, 10):
                with self.subTest(total=total, crates=crates):
                    crate_workers, harness_jobs = proof_kani.worker_split(total, crates)
                    self.assertGreaterEqual(crate_workers, 1)
                    self.assertGreaterEqual(harness_jobs, 1)
                    self.assertLessEqual(crate_workers, crates)
                    self.assertLessEqual(crate_workers * harness_jobs, total)
        self.assertEqual(proof_kani.worker_split(4, 1), (1, 4))
        self.assertEqual(proof_kani.worker_split(4, 10), (2, 2))

    def test_kani_command_adds_features_and_parallel_terse_flags(self):
        target = proof_kani.KaniTarget(
            "baukit-core",
            ROOT / "rust",
            "baukit-core",
            ("media-grants",),
            ("h1",),
        )
        self.assertEqual(
            proof_kani.kani_command(target, 1),
            ["cargo", "kani", "-p", "baukit-core", "--features", "media-grants"],
        )
        self.assertEqual(
            proof_kani.kani_command(target, 2),
            [
                "cargo",
                "kani",
                "-p",
                "baukit-core",
                "--features",
                "media-grants",
                "-j",
                "2",
                "--output-format=terse",
            ],
        )
        verus_target = proof_kani.KaniTarget(
            "verus",
            ROOT / "rust/verus/equivalence",
            None,
            (),
            ("eq_one",),
        )
        self.assertEqual(
            proof_kani.kani_command(verus_target, 4),
            ["cargo", "kani", "-j", "4", "--output-format=terse"],
        )


@dataclass(frozen=True)
class KaniFixture:
    root: Path
    rust_root: Path
    bin_dir: Path
    state: Path


class ProofKaniRunnerTests(unittest.TestCase):
    def make_env(self) -> KaniFixture:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        rust_root = root / "rust"
        write_proof_crate(rust_root, "baukit-core", "baukit_core_ok")
        write_proof_crate(rust_root, "baukit-sync", "baukit_sync_ok")
        write_verus_equivalence(rust_root)
        bin_dir = root / "bin"
        bin_dir.mkdir()
        cargo = bin_dir / "cargo"
        cargo.write_text(FAKE_KANI_CARGO, encoding="utf-8")
        cargo.chmod(0o755)
        state = root / "state"
        state.mkdir()
        return KaniFixture(root, rust_root, bin_dir, state)

    def run_cli(
        self,
        fixture: KaniFixture,
        args: list[str],
        *,
        extra_env: dict[str, str] | None = None,
        state: Path | None = None,
    ):
        run_state = state or fixture.state
        calls_file = run_state / "calls.tsv"
        counts_file = run_state / "counts.txt"
        env = {
            "PATH": f"{fixture.bin_dir}:/usr/bin:/bin",
            "HOME": str(fixture.root),
            "XDG_CACHE_HOME": str(fixture.root / "cache"),
            "PYTHONDONTWRITEBYTECODE": "1",
            "KANI_CALLS": str(calls_file),
            "KANI_STATE": str(run_state),
            "BAUKIT_GATE_COUNTS": str(counts_file),
        }
        if extra_env:
            env.update(extra_env)
        result = run_process(
            [
                "python3",
                str(ROOT / "scripts/proof_kani.py"),
                "--root",
                str(fixture.rust_root),
                *args,
            ],
            capture_output=True,
            text=True,
            check=False,
            env=env,
        )
        calls = (
            [line.split("\t") for line in calls_file.read_text(encoding="utf-8").splitlines()]
            if calls_file.exists()
            else []
        )
        counts = (
            counts_file.read_text(encoding="utf-8").splitlines() if counts_file.exists() else []
        )
        return result, calls, counts

    def test_runs_workspace_crates_in_parallel_with_features_and_counts(self):
        fixture = self.make_env()
        result, calls, counts = self.run_cli(
            fixture,
            ["--jobs", "4"],
            extra_env={"PARTNERS": "baukit-core baukit-sync"},
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        by_crate = {row[0]: row[2] for row in calls}
        self.assertEqual(set(by_crate), {"baukit-core", "baukit-sync"})
        self.assertIn("--features media-grants", by_crate["baukit-core"])
        self.assertIn("-j 2 --output-format=terse", by_crate["baukit-core"])
        self.assertIn("-j 2 --output-format=terse", by_crate["baukit-sync"])
        self.assertEqual(counts, ["checked 1 Kani harnesses", "checked 1 Kani harnesses"])

    def test_verus_equivalence_runs_in_equivalence_dir_with_all_workers(self):
        fixture = self.make_env()
        result, calls, counts = self.run_cli(
            fixture,
            ["--verus-equivalence", "--jobs", "4"],
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(len(calls), 1, calls)
        label, cwd, argv = calls[0]
        self.assertEqual(label, "verus")
        self.assertEqual(Path(cwd).resolve(), (fixture.rust_root / "verus/equivalence").resolve())
        self.assertEqual(argv, "kani -j 4 --output-format=terse")
        self.assertEqual(counts, ["checked 2 Kani harnesses"])

    def test_packages_filter_supports_subset_and_empty_affected_set(self):
        fixture = self.make_env()
        result, calls, counts = self.run_cli(
            fixture,
            ["--packages", "baukit-sync", "--jobs", "2"],
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual([row[0] for row in calls], ["baukit-sync"])
        self.assertEqual(counts, ["checked 1 Kani harnesses"])

        empty_state = fixture.root / "state-empty"
        empty_state.mkdir()
        empty_result, empty_calls, empty_counts = self.run_cli(
            fixture,
            ["--packages", "baukit-openapi"],
            state=empty_state,
        )
        self.assertEqual(empty_result.returncode, 0, empty_result.stdout + empty_result.stderr)
        self.assertEqual(empty_calls, [])
        self.assertEqual(empty_counts, ["checked 0 Kani harnesses"])

    def test_vacuous_and_failing_crates_fail_cleanly_without_stopping_siblings(self):
        fixture = self.make_env()
        result, calls, counts = self.run_cli(
            fixture,
            ["--jobs", "4"],
            extra_env={"VACUOUS_LABELS": "baukit-core"},
        )
        self.assertEqual(result.returncode, 1)
        self.assertEqual({row[0] for row in calls}, {"baukit-core", "baukit-sync"})
        self.assertIn("only 0 of 1 `kani::cover!` reached", result.stderr)
        self.assertEqual(counts, ["checked 1 Kani harnesses"])

    def test_timeout_kills_stalled_crate_cleanly(self):
        fixture = self.make_env()
        result, _, counts = self.run_cli(
            fixture,
            ["--jobs", "2", "--timeout", "1", "baukit-sync"],
            extra_env={"SLEEP_LABELS": "baukit-sync"},
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("timed out after 1s", result.stderr)
        self.assertEqual(counts, [])


if __name__ == "__main__":
    unittest.main()
