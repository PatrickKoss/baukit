from __future__ import annotations

import contextlib
import importlib.util
import io
import sys
import tempfile
import unittest
from pathlib import Path

import proof_headers
import yaml
from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]


def load(name: str):
    spec = importlib.util.spec_from_file_location(
        name.replace("-", "_"), ROOT / "scripts" / f"{name}.py"
    )
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


release_shape = load("check-release-shape")
list_proofs = load("list-proofs")
migrations = load("check-migrations")
vectors = load("regenerate-vectors")

UNGATED_RELEASE = """
on: push
permissions:
  contents: read
jobs:
  publish:
    runs-on: ubuntu-latest
    permissions:
      id-token: write
    steps:
      - run: pnpm install --frozen-lockfile
      - run: pnpm build
      - run: cargo build --release
      - run: npm install --global npm@12.2.2
"""

GATED_RELEASE = """
on: push
jobs:
  on-main:
    runs-on: ubuntu-latest
    steps:
      - run: git merge-base --is-ancestor "$GITHUB_SHA" origin/main
  build:
    needs: on-main
    runs-on: ubuntu-latest
    steps:
      - run: pnpm install --frozen-lockfile
  publish:
    needs: build
    environment: release
    runs-on: ubuntu-latest
    permissions:
      id-token: write
    steps:
      - run: npm install --global npm@12.2.2
      - run: scripts/publish-packages.sh
"""


class ReleaseShapeTest(unittest.TestCase):
    def test_flags_every_gap_in_an_ungated_publish_job(self) -> None:
        violations = release_shape.job_violations(yaml.safe_load(UNGATED_RELEASE), "release.yml")

        self.assertEqual(len(violations), 5)
        joined = "\n".join(violations)
        for expected in (
            "without an environment",
            "`pnpm install`",
            "`pnpm build`",
            "`cargo build`",
            "merge-base",
        ):
            self.assertIn(expected, joined)
        self.assertNotIn("npm install --global", joined)

    def test_accepts_a_gated_publish_only_job(self) -> None:
        self.assertEqual(
            release_shape.job_violations(yaml.safe_load(GATED_RELEASE), "release.yml"), []
        )

    def test_workflow_level_id_token_applies_to_jobs_without_permissions(self) -> None:
        workflow = {"permissions": {"id-token": "write"}, "jobs": {"any": {"steps": []}}}

        self.assertEqual(len(release_shape.job_violations(workflow, "ci.yml")), 2)

    def test_old_release_workflow_fails_and_current_one_passes(self) -> None:
        old = run_process(
            ["git", "show", "44eba6a4:.github/workflows/release.yml"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        if old.returncode == 0:
            self.assertTrue(release_shape.job_violations(yaml.safe_load(old.stdout), "old"))
        self.assertEqual(release_shape.main([str(ROOT / ".github" / "workflows")]), 0)


KERNEL = """
/// `cost <= left` in a comment does not count.
pub fn admit(left: u64, cost: u64) -> bool {
    cost <= left
}

pub struct Bucket;

impl Clone for Bucket {
    fn clone(&self) -> Self {
        let brace = '{';
        Self
    }
}

impl Bucket {
    pub async fn take(&self, cost: u64) -> [u8; 2] {
        // a stray } brace
        query("SELECT '}' WHERE owner = $1", cost <= 1)
    }
}

mod tests {
    fn hidden() {}
}
"""

HARNESSES = """
#[cfg(kani)]
mod proofs {
    /// K-11: admission never exceeds capacity.
    ///
    /// Bounds: unwind 4, cost <= 8.
    /// Guards: baukit_ratelimit::bucket::admit
    /// Mutant: crates/baukit-ratelimit/src/bucket.rs: `cost <= left` -> `cost < left`
    #[kani::proof]
    #[kani::unwind(4)]
    fn admit_bounded() {}

    /// Refill is monotone. No panic. Bounds: every `u64`, no loops.
    #[kani::proof]
    fn inline_bounds() {}

    #[kani::proof]
    fn missing_bounds() {}
}
"""

GUARD = "/// Guards: baukit_ratelimit::bucket::admit"
MUTANT = "/// Mutant: crates/baukit-ratelimit/src/bucket.rs: `cost <= left` -> `cost < left`"


def kani_run(name: str, covers: str) -> str:
    reached = f" ** {covers} cover properties satisfied\n" if covers else ""
    return f"Checking harness proofs::{name}...\n{reached}\nVERIFICATION:- SUCCESSFUL\n"


class ListProofsTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.crate = self.root / "crates" / "baukit-ratelimit"
        self.write("Cargo.toml", '[package]\nname = "baukit-ratelimit"\n')
        self.write("src/bucket.rs", KERNEL)

    def write(self, name: str, text: str) -> None:
        path = self.crate / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def run_main(self, *args: str) -> tuple[int, str]:
        output = io.StringIO()
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
            status = list_proofs.main([*args, "--root", str(self.root)])
        return status, output.getvalue()

    def check_errors(self, *doc: str, item: str = "fn property() {}") -> str:
        self.write("tests/property.rs", "\n".join([*doc, "#[test]", item, ""]))
        status, output = self.run_main("--check")
        self.assertEqual(status, int("ERROR" in output), output)
        return output

    def test_reads_headers_and_bounds(self) -> None:
        self.write("src/proofs.rs", HARNESSES)

        proofs, errors = proof_headers.collect(self.root)

        self.assertEqual(errors, [])
        self.assertEqual(
            [(p.crate, p.name, p.plan_id, p.bounds) for p in proofs],
            [
                ("baukit-ratelimit", "admit_bounded", "K-11", "unwind 4, cost <= 8."),
                ("baukit-ratelimit", "inline_bounds", None, "every `u64`, no loops."),
                ("baukit-ratelimit", "missing_bounds", None, None),
            ],
        )
        self.assertEqual(proofs[0].guards, ("baukit_ratelimit::bucket::admit",))
        self.assertEqual(
            proofs[0].mutants,
            (
                proof_headers.Mutant(
                    "crates/baukit-ratelimit/src/bucket.rs", "cost <= left", "cost < left"
                ),
            ),
        )
        table = list_proofs.table(proofs)
        admit_row = "| K-11 | baukit-ratelimit | `admit_bounded` | unwind 4, cost <= 8. |"
        self.assertIn(admit_row, table)
        self.assertIn("| - | baukit-ratelimit | `missing_bounds` | missing |", table)

    def test_check_names_each_missing_line(self) -> None:
        self.write("src/proofs.rs", HARNESSES)

        status, output = self.run_main("--check")

        self.assertEqual(status, 1)
        self.assertNotIn("admit_bounded", output)
        self.assertIn("inline_bounds: no `Guards:` doc line", output)
        self.assertIn("inline_bounds: no `Mutant:` doc line", output)
        self.assertIn("missing_bounds: no `Bounds:` doc line", output)

    def test_kani_log_shows_every_harness_verified_and_reached(self) -> None:
        self.write("src/proofs.rs", HARNESSES)
        self.write("tests/property.rs", f"/// P-01: holds.\n{GUARD}\n{MUTANT}\nfn p() {{}}\n")
        names = ("admit_bounded", "inline_bounds", "missing_bounds")
        log = self.root / "kani.log"

        def errors(*covers: str) -> tuple[int, str]:
            runs = zip(names, covers, strict=False)
            log.write_text("".join(kani_run(name, cover) for name, cover in runs), encoding="utf-8")
            return self.run_main("--kani-log", "baukit-ratelimit", str(log))

        self.assertEqual(errors("1 of 1", "2 of 2", "1 of 1"), (0, ""))
        status, output = errors("0 of 1", "")
        self.assertEqual(status, 1)
        self.assertIn("admit_bounded: only 0 of 1 `kani::cover!` reached", output)
        self.assertIn("inline_bounds: no `kani::cover!`", output)
        self.assertIn("missing_bounds: Kani did not run it", output)

    def test_property_test_with_an_id_needs_a_header(self) -> None:
        self.assertIn("0 header errors", self.check_errors("/// P-01: holds.", GUARD, MUTANT))
        self.assertIn("0 header errors", self.check_errors("/// Not a proof, unlike P-01."))
        self.assertIn("no `Guards:` doc line", self.check_errors("/// P-01: holds.", MUTANT))
        self.assertIn("no `Mutant:` doc line", self.check_errors("/// P-01: holds.", GUARD))
        self.assertIn(
            "no `Guards:` doc line",
            self.check_errors(
                "/// Twin.", "///", "/// V-01: holds.", item="pub proof fn replay() {}"
            ),
        )

    def test_a_header_survives_a_multi_line_attribute(self) -> None:
        output = self.check_errors("/// P-01: holds.", "#[cfg(", '    feature = "x]"', ")]")

        self.assertIn("property: no `Guards:` doc line", output)

    def test_header_that_belongs_to_no_proof_fails(self) -> None:
        self.assertIn("put it on the test", self.check_errors("//! P-01: holds."))
        self.assertIn("without a plan id", self.check_errors("/// Holds.", GUARD, MUTANT))
        self.assertIn(
            "an item that is no function", self.check_errors("/// P-01: holds.", item="struct P;")
        )

    def test_fuzz_target_carries_the_header_in_its_module_docs(self) -> None:
        target = "fuzz_target!(|data: &[u8]| {});"

        output = self.check_errors("//! P-01: never panics.", item=target)

        self.assertIn("property: no `Guards:` doc line", output)

    def test_guards_must_name_a_function_with_a_body(self) -> None:
        for path in (
            "baukit_core::bucket::admit",
            "baukit_ratelimit::bucket::refill",
            "baukit_ratelimit::bucket::hidden",
            "baukit_ratelimit::bucket::Other::take",
        ):
            with self.subTest(path):
                output = self.check_errors("/// P-01: holds.", f"/// Guards: {path}", MUTANT)
                self.assertIn(f"`Guards: {path}` names no function", output)

    def test_mutant_text_occurs_once_in_the_guarded_function(self) -> None:
        take = "/// Guards: baukit_ratelimit::bucket::Bucket::take"
        mutant = "/// Mutant: crates/baukit-ratelimit/src/bucket.rs: "
        cases = [
            (GUARD, "`cost < left` -> `true`", "occurs 0 times"),
            (GUARD, "`left` -> `cost`", "occurs 2 times"),
            (take, "`cost <= left` -> `true`", "occurs 0 times"),
            (take, "`stray` -> `lost`", "occurs 0 times"),
            (GUARD, "`cost <= left` -> `cost <= left`", "changes nothing"),
            (take, "`owner = $1` -> `true`", "0 header errors"),
        ]
        for guard, change, expected in cases:
            with self.subTest(change):
                self.assertIn(
                    expected, self.check_errors("/// P-01: holds.", guard, mutant + change)
                )

    def test_malformed_lines_fail(self) -> None:
        for line in (
            "/// Guards: `baukit_ratelimit::bucket::admit`",
            "/// Guards: admit",
            "/// Mutant: crates/baukit-ratelimit/src/bucket.rs: `cost <= left` becomes `true`",
            "/// See Mutant: above",
        ):
            with self.subTest(line):
                output = self.check_errors("/// P-01: holds.", GUARD, MUTANT, line)
                self.assertIn(f"malformed header line `{line[4:]}`", output)


class ModelDriftTest(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.repo = Path(self.directory.name)
        self.git("init", "--quiet")

    def tearDown(self) -> None:
        self.directory.cleanup()

    def git(self, *args: str) -> str:
        identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"]
        result = run_process(
            ["git", "-C", str(self.repo), *identity, *args], capture_output=True, text=True
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout.strip()

    def write(self, name: str, text: str) -> None:
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def commit(self, message: str) -> str:
        self.git("add", "-A")
        self.git("commit", "--quiet", "-m", message)
        return self.git("rev-parse", "HEAD")

    def model(self, synced: str) -> None:
        self.write(
            "models/Lease/Lease.tla",
            "---- MODULE Lease ----\n\\* M-01: a lease.\n\\* Guards: src/lease.rs\n"
            f"\\* Mutant: src/lease.rs: `a` -> `b`\n\\* Synced: {synced}\n====\n",
        )

    def stale(self) -> tuple[int, list[str]]:
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = list_proofs.main(["--stale", "--repo", str(self.repo)])
        return status, output.getvalue().splitlines()

    def test_lists_commits_on_guarded_and_emitting_files_until_synced_moves(self) -> None:
        self.write("src/lease.rs", "fn a() {}\n")
        self.write("src/emit.rs", "fn e() {}\n")
        self.write("models/Lease/LeaseTrace.tla", "---- MODULE LeaseTrace ----\n====\n")
        self.model("0000000")
        self.model(self.commit("base"))
        self.commit("sync the model")
        self.write("src/lease.rs", "fn a() { b() }\n")
        self.commit("change the lease")
        self.write("src/emit.rs", 'fn e() { trace_event!("Lease", "Acquire") }\n')
        self.commit("emit an event")
        self.write("src/other.rs", "fn o() {}\n")
        self.commit("unrelated")

        status, lines = self.stale()

        self.assertEqual(status, 0)
        self.assertRegex(lines[0], r"^models/Lease/Lease.tla: 2 commits since \w+ touched")
        self.assertEqual(
            [line.split(" ", 3)[-1] for line in lines[1:3]], ["emit an event", "change the lease"]
        )

        head = self.git("rev-parse", "HEAD")
        self.model(head)
        self.commit("move Synced")
        status, lines = self.stale()

        self.assertEqual(status, 0)
        self.assertEqual(lines[0], f"models/Lease/Lease.tla: in sync with {head}")

    def test_a_sha_missing_from_a_shallow_clone_is_reported_not_failed(self) -> None:
        self.write("src/lease.rs", "fn a() {}\n")
        self.model("ab" * 20)
        self.commit("base")

        status, lines = self.stale()

        self.assertEqual(status, 0)
        self.assertIn("is not in this clone; fetch the full history", lines[0])


class MigrationOrderTest(unittest.TestCase):
    def test_repository_order_is_consistent(self) -> None:
        plan = migrations.load_plan()

        self.assertEqual(migrations.order_errors(plan, ROOT / "rust" / "crates"), [])

    def test_rejects_a_crate_before_its_dependency(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            crates = Path(directory)
            for name in ("baukit-jobs", "baukit-erasure", "baukit-extra"):
                (crates / name / "migrations").mkdir(parents=True)
                (crates / name / "migrations" / "0001.sql").write_text(
                    "SELECT 1;\n", encoding="utf-8"
                )
            plan = migrations.Plan(
                [
                    {"name": "baukit-erasure", "after": ["baukit-jobs"]},
                    {"name": "baukit-jobs", "after": []},
                ],
                frozenset(),
                "postgres",
            )

            errors = migrations.order_errors(plan, crates)

        self.assertIn("baukit-erasure must come after baukit-jobs", errors)
        self.assertIn("baukit-extra has migrations but is not listed", errors)


class DoubleApplyTest(unittest.TestCase):
    def test_second_pass_reruns_only_files_newer_than_the_shipped_baseline(self) -> None:
        plan = migrations.load_plan()
        shipped = next(iter(plan.shipped))
        files = plan.files()
        newer = [path for path in files if not plan.is_shipped(path)]

        reruns = migrations.rerun_files(plan)

        self.assertEqual(reruns, newer)
        self.assertNotIn(migrations.ROOT / shipped, reruns)

    def test_schema_comparison_ignores_pg_dump_restrict_keys(self) -> None:
        first = "\\restrict abc\nCREATE TABLE t ();\n\\unrestrict abc\n"
        second = "\\restrict xyz\nCREATE TABLE t ();\n\\unrestrict xyz\n"

        self.assertEqual(migrations.normalized_schema(first), migrations.normalized_schema(second))
        self.assertNotEqual(
            migrations.normalized_schema(first), migrations.normalized_schema("CREATE TABLE u ();")
        )

    def test_no_transaction_file_goes_to_postgres_as_one_query(self) -> None:
        sql = "-- no-transaction\nSET lock_timeout = '1s';\nCREATE INDEX CONCURRENTLY i ON t (c);\n"

        args, stdin = migrations.psql_input(sql)

        self.assertEqual(args, ["-c", sql])
        self.assertIsNone(stdin)

    def test_transactional_file_runs_in_one_transaction_from_stdin(self) -> None:
        sql = "CREATE TABLE t ();\n"

        args, stdin = migrations.psql_input(sql)

        self.assertEqual(args, ["--single-transaction", "-f", "-"])
        self.assertEqual(stdin, sql)


class ModelsStepTest(unittest.TestCase):
    def test_models_step_hands_an_explicit_jar_to_models_check(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            jar = Path(directory) / "missing.jar"
            result = run_process(
                ["sh", str(ROOT / "scripts" / "ci-gate.sh"), "--step", "models"],
                env={"PATH": "/usr/bin:/bin", "TLA2TOOLS_JAR": str(jar), "TLC_WORKERS": "1"},
                capture_output=True,
                text=True,
                timeout=120,
            )

        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f"missing {jar}; run scripts/install-deploy-tools.sh", result.stderr)


FAKE_CARGO = """#!/bin/sh
echo "$*" >> "$(dirname "$0")/calls"
case "$*" in *"$FAILING_CARGO_ARGUMENT"*) exit 101 ;; esac
[ "$1" != metadata ] || echo '{"packages": [{"targets": [{}]}]}'
"""


class RustClippyStepTest(unittest.TestCase):
    def run_step(self, failing_argument: str) -> tuple[int, list[str]]:
        with tempfile.TemporaryDirectory() as directory:
            cargo = Path(directory) / "cargo"
            cargo.write_text(FAKE_CARGO, encoding="utf-8")
            cargo.chmod(0o755)
            result = run_process(
                ["sh", str(ROOT / "scripts" / "ci-gate.sh"), "--step", "rust-clippy"],
                env={
                    "PATH": f"{directory}:/usr/bin:/bin",
                    "FAILING_CARGO_ARGUMENT": failing_argument,
                    "CARGO_TARGET_DIR": directory,
                },
                capture_output=True,
                text=True,
                timeout=120,
            )
            calls = (Path(directory) / "calls").read_text(encoding="utf-8").splitlines()
        return result.returncode, [call for call in calls if call.startswith("clippy ")]

    def test_the_step_lints_default_features_and_all_features(self) -> None:
        returncode, calls = self.run_step("no such argument")

        self.assertEqual(returncode, 0)
        self.assertEqual(["--all-features" in call for call in calls], [False, True])

    def test_a_finding_behind_an_optional_feature_fails_the_step(self) -> None:
        returncode, _ = self.run_step("--all-features")

        self.assertNotEqual(returncode, 0)

    def test_a_finding_with_default_features_fails_the_step(self) -> None:
        returncode, calls = self.run_step("--all-targets -- ")

        self.assertNotEqual(returncode, 0)
        self.assertEqual(len(calls), 1)


class VectorRegistryTest(unittest.TestCase):
    def test_every_generated_vector_needs_one_generator(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "fixtures" / "hlc").mkdir(parents=True)
            (root / "fixtures" / "hlc" / "generated-v1.json").write_text("{}", encoding="utf-8")

            self.assertEqual(
                vectors.registry_errors([], root),
                ["fixtures/hlc/generated-v1.json has no generator in vector-generators.toml"],
            )
            self.assertEqual(
                vectors.registry_errors([{"output": "fixtures/hlc/generated-v1.json"}], root), []
            )

    def test_a_command_several_outputs_share_runs_once(self) -> None:
        shared = ["rust/target/vectors/debug/examples/differential_vectors"]
        entries = [
            {"output": "a", "command": shared},
            {"output": "b", "command": ["python3", "gen.py"]},
            {"output": "c", "command": shared},
        ]

        self.assertEqual(vectors.distinct_commands(entries), [shared, ["python3", "gen.py"]])

    def test_built_binaries_resolve_from_the_repo_root(self) -> None:
        root = Path("/repo")

        self.assertEqual(
            vectors.resolve(["rust/target/vectors/debug/examples/gen_vectors", "--x"], root),
            ["/repo/rust/target/vectors/debug/examples/gen_vectors", "--x"],
        )
        self.assertEqual(vectors.resolve(["cargo", "test"], root), ["cargo", "test"])


if __name__ == "__main__":
    unittest.main()
