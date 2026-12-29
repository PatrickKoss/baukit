import re
import tempfile
import unittest
from dataclasses import dataclass
from pathlib import Path

from process_runner import run_process
from test_strict_gate_helpers import COUNT_STUBS

ROOT = Path(__file__).resolve().parents[1]
FAKE_CARGO = """#!/bin/sh
case "$*" in
  *"fuzz list"*) echo parser ;;
  *"fuzz run"*) printf '%s\\n' "$*" > "$FUZZ_ARGS" ;;
esac
"""
FAKE_RUSTC = '#!/bin/sh\necho "host: x86_64-unknown-linux-gnu"\n'
RENDEZVOUS_SECONDS = 10
# Each run records its argv, waits for its partner when PARTNERS is set, then fails if listed.
FAKE_PARALLEL_CARGO = f"""#!/bin/sh
case "$*" in
  *"fuzz list"*) printf '%s\\n' $FUZZ_TARGETS; exit 0 ;;
  *"fuzz run"*) ;;
  *"fuzz build"*) exit "${{FUZZ_BUILD_STATUS:-0}}" ;;
  *) exit 0 ;;
esac
name=$6
printf '%s\\n' "$*" > "$FUZZ_ARGS/$name"
: > "$FUZZ_ARGS/$name.started"
for partner in ${{PARTNERS:-}}; do
  [ "$partner" = "$name" ] && continue
  waited=0
  until [ -e "$FUZZ_ARGS/$partner.started" ]; do
    [ "$waited" -ge {RENDEZVOUS_SECONDS} ] && exit 3
    sleep 1
    waited=$((waited + 1))
  done
done
echo "log of $name"
case " $FUZZ_FAIL " in *" $name "*) exit 1 ;; esac
exit 0
"""
TEMPLATE_GATE = ROOT / "templates/common/__strict__/scripts/quality-gate.sh"
TEMPLATE_FUZZ_FUNCTIONS = (
    "exit_if_fuzz_stops",
    "stop_fuzz",
    "check_fuzz_budgets",
    "fuzz_budget",
    "fuzz_target",
    "report_fuzz_seconds",
    "fuzz_worker",
    "step_fuzz",
)
TIMING_LINE = re.compile(r"^fuzz:(\w+) (\d+)$")


@dataclass(frozen=True)
class Budget:
    seconds: object = "7"
    table: str | None = None


SCRIPT_BUDGET = Budget(("7",))
STEP_BUDGET = Budget()


@dataclass(frozen=True)
class ScriptOptions:
    partners: str = ""
    fail: str = ""
    log_dir: Path | None = None
    budget: Budget = SCRIPT_BUDGET
    extra_args: tuple[str, ...] = ()
    extra_env: dict[str, str] | None = None
    targets: str = "alpha beta"
    seed_targets: tuple[str, ...] = ()
    cargo_body: str = FAKE_PARALLEL_CARGO


def template_function(name):
    match = re.search(rf"^{name}\(\) \{{\n.*?^\}}\n", TEMPLATE_GATE.read_text(), re.M | re.S)
    assert match, f"{name} is missing from the strict gate"
    return match.group(0)


def install_fakes(root, cargo):
    bin_dir = root / "bin"
    bin_dir.mkdir()
    for name, body in (("cargo", cargo), ("rustc", FAKE_RUSTC)):
        (bin_dir / name).write_text(body)
        (bin_dir / name).chmod(0o755)
    return bin_dir


class ParallelFuzzCase(unittest.TestCase):
    def assert_timings_per_target(self, log_dir):
        lines = (log_dir / "timings.txt").read_text().splitlines()
        matches = [TIMING_LINE.match(line) for line in lines]
        self.assertTrue(all(matches), lines)
        self.assertEqual(sorted(match.group(1) for match in matches), ["alpha", "beta"])

    def assert_target_args(self, args_dir, name):
        args = (args_dir / name).read_text().split()
        corpora = args[args.index(name) + 1 : args.index("--")]
        self.assertEqual(corpora[1], f"corpus/{name}", args)
        self.assertNotEqual(corpora[0], f"corpus/{name}", args)
        self.assertIn(f"-artifact_prefix=artifacts/{name}/", args)
        return args

    def fake_env(self, root, jobs, partners="", fail=""):
        args_dir = root / "args"
        args_dir.mkdir()
        bin_dir = install_fakes(root, FAKE_PARALLEL_CARGO)
        env = {
            "PATH": f"{bin_dir}:/usr/bin:/bin",
            "FUZZ_ARGS": str(args_dir),
            "FUZZ_TARGETS": "alpha beta",
            "PARTNERS": partners,
            "FUZZ_FAIL": fail,
            "BAUKIT_FUZZ_JOBS": str(jobs),
        }
        return env, args_dir


class ParallelFuzzScriptTests(ParallelFuzzCase):
    def run_all(self, jobs, partners="", fail="", log_dir=None, budget=SCRIPT_BUDGET):
        return self.run_script_with(
            jobs,
            ScriptOptions(partners=partners, fail=fail, log_dir=log_dir, budget=budget),
        )

    def run_script_with(self, jobs, options):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        (root / "scripts").mkdir()
        (root / "rust/fuzz").mkdir(parents=True)
        for seeded in options.seed_targets:
            seed_dir = root / "rust/fuzz/corpus" / seeded
            seed_dir.mkdir(parents=True, exist_ok=True)
            (seed_dir / "seed1").write_text("seed-bytes")
        if options.budget.table is not None:
            (root / "rust/fuzz/budgets.txt").write_text(options.budget.table)
        (root / "scripts/fuzz.sh").write_text((ROOT / "scripts/fuzz.sh").read_text())
        args_dir = root / "args"
        args_dir.mkdir()
        bin_dir = install_fakes(root, options.cargo_body)
        env = {
            "PATH": f"{bin_dir}:/usr/bin:/bin",
            "FUZZ_ARGS": str(args_dir),
            "FUZZ_TARGETS": options.targets,
            "PARTNERS": options.partners,
            "FUZZ_FAIL": options.fail,
            "BAUKIT_FUZZ_JOBS": str(jobs),
        }
        if options.log_dir is not None:
            env["BAUKIT_GATE_LOG_DIR"] = str(options.log_dir)
        if options.extra_env:
            env.update(options.extra_env)
        command = ["sh", str(root / "scripts/fuzz.sh"), *options.extra_args]
        if not options.extra_args:
            command += ["all", *options.budget.seconds]
        result = run_process(
            command,
            capture_output=True,
            text=True,
            check=False,
            env=env,
        )
        return result, args_dir

    def test_two_jobs_run_both_targets_at_once_with_their_own_arguments(self):
        result, args_dir = self.run_all(2, partners="alpha beta")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for name in ("alpha", "beta"):
            args = self.assert_target_args(args_dir, name)
            self.assertIn("-max_total_time=7", args)
            self.assertIn("-print_final_stats=1", args)
            self.assertIn(f"fuzz.sh: {name} for 7s\nlog of {name}\n", result.stdout)
        self.assertIn("fuzz.sh: no crashes", result.stdout)

    def test_a_failing_target_is_named_and_does_not_stop_the_other(self):
        result, args_dir = self.run_all(2, partners="alpha beta", fail="alpha")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("fuzz.sh: crashes in: alpha (", result.stderr)
        self.assertIn("log of beta", result.stdout)
        self.assertTrue((args_dir / "beta").exists())

    def test_one_job_runs_the_targets_in_order(self):
        result, args_dir = self.run_all(1, fail="beta")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("fuzz.sh: crashes in: beta (", result.stderr)
        self.assertLess(result.stdout.index("log of alpha"), result.stdout.index("fuzz.sh: beta"))
        for name in ("alpha", "beta"):
            self.assert_target_args(args_dir, name)

    def test_each_target_logs_its_seconds_into_the_gate_timings(self):
        for jobs in (1, 2):
            with self.subTest(jobs=jobs), tempfile.TemporaryDirectory() as log_dir:
                result, _ = self.run_all(jobs, log_dir=Path(log_dir))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertRegex(result.stdout, r"fuzz\.sh: alpha took \d+ s")
                self.assertRegex(result.stdout, r"fuzz\.sh: beta took \d+ s")
                self.assert_timings_per_target(Path(log_dir))

    def test_a_budget_entry_applies_and_other_targets_get_the_default(self):
        result, args_dir = self.run_all(1, budget=Budget((), "# comment\nalpha 20  # plateau\n"))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("-max_total_time=20", self.assert_target_args(args_dir, "alpha"))
        self.assertIn("-max_total_time=30", self.assert_target_args(args_dir, "beta"))

    def test_an_explicit_seconds_argument_overrides_every_budget(self):
        result, args_dir = self.run_all(1, budget=Budget(("1800",), "alpha 20\n"))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for name in ("alpha", "beta"):
            self.assertIn("-max_total_time=1800", self.assert_target_args(args_dir, name))

    def test_a_budget_for_an_unknown_target_fails_before_fuzzing(self):
        result, args_dir = self.run_all(1, budget=Budget(("1800",), "alpha 20\ngone 20\n"))
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("budgets.txt names unknown target 'gone'", result.stderr)
        self.assertFalse((args_dir / "alpha").exists())

    def test_a_budget_must_be_a_positive_integer(self):
        for line in ("alpha 0", "alpha soon", "alpha 20 30", "alpha"):
            with self.subTest(line=line):
                result, _ = self.run_all(1, budget=Budget((), line + "\n"))
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn("budget of alpha must be a positive integer", result.stderr)

    def test_jobs_must_be_a_positive_integer(self):
        for jobs in ("0", "two"):
            result, _ = self.run_all(jobs)
            self.assertEqual(result.returncode, 2, result.stderr)
            self.assertIn("BAUKIT_FUZZ_JOBS must be a positive integer", result.stderr)

    def test_work_stealing_lets_a_fast_worker_run_the_third_target_while_the_first_blocks(self):
        # Under static modulo sharding (pos % 2), alpha (1) and gamma (3) share one worker,
        # so gamma could never run while alpha waits for gamma to finish.
        stealing_cargo = f"""#!/bin/sh
case "$*" in
  *"fuzz list"*) printf '%s\\n' $FUZZ_TARGETS; exit 0 ;;
  *"fuzz run"*) ;;
  *) exit 0 ;;
esac
name=$6
printf '%s\\n' "$*" > "$FUZZ_ARGS/$name"
if [ "$name" = alpha ]; then
  waited=0
  until [ -e "$FUZZ_ARGS/gamma.done" ]; do
    [ "$waited" -ge {RENDEZVOUS_SECONDS} ] && exit 3
    sleep 1
    waited=$((waited + 1))
  done
fi
: > "$FUZZ_ARGS/$name.done"
echo "log of $name"
"""
        result, args_dir = self.run_script_with(
            2,
            ScriptOptions(targets="alpha beta gamma", cargo_body=stealing_cargo),
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for name in ("alpha", "beta", "gamma"):
            self.assertTrue((args_dir / f"{name}.done").exists(), name)

    def test_corpus_only_replays_seeded_targets_with_runs_zero_and_empty_targets_with_runs_one(
        self,
    ):
        with tempfile.TemporaryDirectory() as counts_dir:
            counts_file = Path(counts_dir) / "counts.txt"
            result, args_dir = self.run_script_with(
                2,
                ScriptOptions(
                    partners="alpha beta",
                    extra_args=("--corpus-only",),
                    extra_env={"BAUKIT_GATE_COUNTS": str(counts_file)},
                    seed_targets=("alpha",),
                ),
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            alpha_args = self.assert_target_args(args_dir, "alpha")
            beta_args = self.assert_target_args(args_dir, "beta")
            self.assertIn("-runs=0", alpha_args)
            self.assertIn("-runs=1", beta_args)
            self.assertFalse(any(arg.startswith("-max_total_time=") for arg in alpha_args))
            self.assertFalse(any(arg.startswith("-max_total_time=") for arg in beta_args))
            self.assertIn("fuzz.sh: alpha corpus replay (-runs=0)", result.stdout)
            self.assertIn("fuzz.sh: beta smoke run (-runs=1, empty corpus)", result.stdout)
            self.assertEqual(counts_file.read_text().strip(), "checked 2 fuzz targets")

    def test_fuzz_mode_env_enables_corpus_only_and_crashes_fail_loudly(self):
        result, args_dir = self.run_script_with(
            2,
            ScriptOptions(
                fail="alpha",
                extra_args=("all",),
                extra_env={"BAUKIT_FUZZ_MODE": "corpus"},
                seed_targets=("alpha",),
            ),
        )
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("-runs=0", self.assert_target_args(args_dir, "alpha"))
        self.assertIn("-runs=1", self.assert_target_args(args_dir, "beta"))
        self.assertIn("fuzz.sh: crashes in: alpha (", result.stderr)

    def test_invalid_mode_or_conflicting_corpus_seconds_exits_with_usage_error(self):
        cases = (
            (("--corpus-only", "all", "10"), None, "cannot be combined with a seconds budget"),
            (("--bogus",), None, "unknown option '--bogus'"),
            (
                ("all",),
                {"BAUKIT_FUZZ_MODE": "fast"},
                "BAUKIT_FUZZ_MODE must be 'timed' or 'corpus'",
            ),
        )
        for extra_args, extra_env, message in cases:
            with self.subTest(extra_args=extra_args, extra_env=extra_env):
                result, _ = self.run_script_with(
                    1,
                    ScriptOptions(extra_args=extra_args, extra_env=extra_env),
                )
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn(message, result.stderr)

    def test_comma_separated_targets_run_selected_targets_and_reject_unknown(self):
        result, args_dir = self.run_script_with(
            2,
            ScriptOptions(
                partners="alpha gamma",
                extra_args=("alpha,gamma", "15"),
                extra_env={"FUZZ_TARGETS": "alpha beta gamma"},
            ),
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue((args_dir / "alpha").exists())
        self.assertTrue((args_dir / "gamma").exists())
        self.assertFalse((args_dir / "beta").exists())

        bad, _ = self.run_script_with(
            1,
            ScriptOptions(
                extra_args=("alpha,missing", "15"),
                extra_env={"FUZZ_TARGETS": "alpha beta gamma"},
            ),
        )
        self.assertEqual(bad.returncode, 2, bad.stdout + bad.stderr)
        self.assertIn("unknown target 'missing'", bad.stderr)


class TemplateParallelFuzzTests(ParallelFuzzCase):
    def run_step(self, jobs, partners="", fail="", log_dir=None, budget=STEP_BUDGET, **settings):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        (root / "backend/fuzz").mkdir(parents=True)
        (root / "backend/Cargo.lock").write_text("")
        if budget.table is not None:
            (root / "backend/fuzz/budgets.txt").write_text(budget.table)
        env, args_dir = self.fake_env(root, jobs, partners, fail)
        if budget.seconds is not None:
            env["BAUKIT_FUZZ_SECONDS"] = budget.seconds
        if log_dir is not None:
            env["BAUKIT_GATE_LOG_DIR"] = str(log_dir)
        env |= settings
        script = (
            f"set -eu\nworkers=1\nrepository_root={root}\n"
            + COUNT_STUBS
            + "".join(map(template_function, TEMPLATE_FUZZ_FUNCTIONS))
        )
        result = run_process(
            ["sh", "-c", script + "step_fuzz"],
            capture_output=True,
            text=True,
            check=False,
            cwd=root,
            env=env,
        )
        return result, args_dir

    def test_two_jobs_run_both_targets_at_once(self):
        result, args_dir = self.run_step(2, partners="alpha beta")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for name in ("alpha", "beta"):
            self.assertIn("-max_total_time=7", self.assert_target_args(args_dir, name))
            self.assertIn(f"fuzz {name} for 7s\nlog of {name}\n", result.stdout)

    def test_a_failing_target_is_named_and_does_not_stop_the_other(self):
        result, args_dir = self.run_step(2, partners="alpha beta", fail="alpha")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("fuzz crashes in: alpha (", result.stderr)
        self.assertTrue((args_dir / "beta").exists())

    def test_each_target_logs_its_seconds_into_the_gate_timings(self):
        for jobs in (1, 2):
            with self.subTest(jobs=jobs), tempfile.TemporaryDirectory() as log_dir:
                result, _ = self.run_step(jobs, log_dir=Path(log_dir))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertRegex(result.stdout, r"quality gate: fuzz alpha took \d+ s")
                self.assert_timings_per_target(Path(log_dir))

    def test_a_failing_build_fails_the_step_before_fuzzing(self):
        result, args_dir = self.run_step(2, FUZZ_BUILD_STATUS="101")
        self.assertEqual(result.returncode, 101, result.stdout + result.stderr)
        self.assertEqual(list(args_dir.iterdir()), [])

    def test_a_budget_entry_applies_and_other_targets_get_the_default(self):
        result, args_dir = self.run_step(2, budget=Budget(None, "# comment\nbeta 5\n"))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("-max_total_time=30", self.assert_target_args(args_dir, "alpha"))
        self.assertIn("-max_total_time=5", self.assert_target_args(args_dir, "beta"))

    def test_fuzz_seconds_overrides_every_budget(self):
        result, args_dir = self.run_step(1, budget=Budget("1800", "beta 5\n"))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for name in ("alpha", "beta"):
            self.assertIn("-max_total_time=1800", self.assert_target_args(args_dir, name))

    def test_a_budget_for_an_unknown_target_fails_before_fuzzing(self):
        result, args_dir = self.run_step(1, budget=Budget("7", "csv 5\n"))
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("budgets.txt names unknown target 'csv'", result.stderr)
        self.assertFalse((args_dir / "alpha").exists())

    def test_a_budget_must_be_a_positive_integer(self):
        for line in ("beta 0", "beta soon", "beta 5 6", "beta"):
            with self.subTest(line=line):
                result, _ = self.run_step(1, budget=Budget(None, line + "\n"))
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn("not a positive integer", result.stderr)

    def test_one_job_keeps_running_after_a_crash(self):
        result, args_dir = self.run_step(1, fail="alpha")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("fuzz crashes in: alpha (", result.stderr)
        self.assert_target_args(args_dir, "beta")


class FuzzScriptTests(unittest.TestCase):
    def run_script(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "scripts").mkdir()
            (root / "rust/fuzz").mkdir(parents=True)
            (root / "scripts/fuzz.sh").write_text((ROOT / "scripts/fuzz.sh").read_text())
            bin_dir = root / "bin"
            bin_dir.mkdir()
            for name, body in (("cargo", FAKE_CARGO), ("rustc", FAKE_RUSTC)):
                (bin_dir / name).write_text(body)
                (bin_dir / name).chmod(0o755)
            args_file = root / "args"
            env = {"PATH": f"{bin_dir}:/usr/bin:/bin", "FUZZ_ARGS": str(args_file)}
            result = run_process(
                ["sh", str(root / "scripts/fuzz.sh"), "parser", "1"],
                capture_output=True,
                text=True,
                check=False,
                env=env,
            )
            args = args_file.read_text().split() if args_file.exists() else []
            return result, args

    def test_new_inputs_go_to_a_scratch_directory_before_the_seed_directory(self):
        result, args = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        corpora = args[args.index("parser") + 1 : args.index("--")]
        self.assertEqual(len(corpora), 2, args)
        self.assertNotEqual(corpora[0], "corpus/parser")
        self.assertEqual(corpora[1], "corpus/parser")

    def test_template_fuzz_step_lists_the_seed_directory_last(self):
        script = (ROOT / "templates/common/__strict__/scripts/quality-gate.sh").read_text()
        self.assertIn('"$fuzz_scratch/$target" "corpus/$target"', script)

    def resolve_template_fuzz_scratch(self, log_dir):
        script = (ROOT / "templates/common/__strict__/scripts/quality-gate.sh").read_text()
        assignment = next(
            line.strip() for line in script.splitlines() if line.strip().startswith("fuzz_scratch=")
        )
        env = {"PATH": "/usr/bin:/bin"}
        if log_dir is not None:
            env["BAUKIT_GATE_LOG_DIR"] = log_dir
        with tempfile.TemporaryDirectory() as directory:
            result = run_process(
                ["sh", "-c", f'{assignment}; printf %s "$fuzz_scratch"'],
                capture_output=True,
                text=True,
                check=True,
                cwd=directory,
                env=env,
            )
            return Path(directory).resolve(), result.stdout

    def test_template_fuzz_scratch_keeps_an_absolute_gate_log_dir(self):
        _, scratch = self.resolve_template_fuzz_scratch("/var/gate-logs")
        self.assertEqual(scratch, "/var/gate-logs/fuzz-corpus")

    def test_template_fuzz_scratch_defaults_under_the_working_directory(self):
        cwd, scratch = self.resolve_template_fuzz_scratch(None)
        self.assertEqual(Path(scratch).resolve(), cwd / ".quality-gate/fuzz-corpus")


FAKE_RUSTUP = """#!/bin/sh
printf '%s\\n' "$*" >> "$TOOLCHAINS"
touch "$TOOLCHAINS.installed"
"""
RUSTC_THAT_NEEDS_AN_INSTALL = """#!/bin/sh
[ -e "$TOOLCHAINS.installed" ] || exit 1
echo "host: x86_64-unknown-linux-gnu"
"""
CARGO_THAT_NAMES_ITS_TOOLCHAIN = """#!/bin/sh
printf '%s\\n' "$1" >> "$TOOLCHAINS.used"
case "$*" in *"fuzz list"*) printf '%s\\n' $FUZZ_TARGETS ;; esac
"""


class PinnedToolchainTests(unittest.TestCase):
    def test_a_missing_nightly_is_installed_by_date_and_used_for_every_command(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bin_dir = install_fakes(root, CARGO_THAT_NAMES_ITS_TOOLCHAIN)
            (bin_dir / "rustc").write_text(RUSTC_THAT_NEEDS_AN_INSTALL)
            (bin_dir / "rustup").write_text(FAKE_RUSTUP)
            (bin_dir / "rustup").chmod(0o755)
            log = root / "toolchains"
            targets = sorted(path.stem for path in (ROOT / "rust/fuzz/fuzz_targets").glob("*.rs"))
            env = {
                "PATH": f"{bin_dir}:/usr/bin:/bin",
                "TOOLCHAINS": str(log),
                "FUZZ_TARGETS": " ".join(targets),
            }
            for _ in range(2):
                result = run_process(
                    ["sh", ROOT / "scripts/fuzz.sh", "--corpus-only", targets[0]],
                    env=env,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
            [install] = log.read_text().splitlines()
            dated = re.fullmatch(
                r"toolchain install (nightly-\d{4}-\d{2}-\d{2}) --profile minimal", install
            )
            self.assertIsNotNone(dated, install)
            used = set((root / "toolchains.used").read_text().splitlines())
            self.assertEqual(used, {f"+{dated.group(1)}"})

    def test_template_step_fuzz_installs_missing_dated_nightly_and_uses_it(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bin_dir = install_fakes(root, CARGO_THAT_NAMES_ITS_TOOLCHAIN)
            (bin_dir / "rustc").write_text(RUSTC_THAT_NEEDS_AN_INSTALL)
            (bin_dir / "rustup").write_text(FAKE_RUSTUP)
            (bin_dir / "rustup").chmod(0o755)
            fuzz_dir = root / "backend/fuzz"
            fuzz_dir.mkdir(parents=True)
            (root / "backend/Cargo.lock").write_text("")
            log = root / "toolchains"
            functions = "\n".join(template_function(name) for name in TEMPLATE_FUZZ_FUNCTIONS)
            script = (
                f"set -eu\nrepository_root={root}\nworkers=1\nfuzz_stop_file=\n"
                f"{COUNT_STUBS}\n{functions}\nstep_fuzz\n"
            )
            env = {
                "PATH": f"{bin_dir}:/usr/bin:/bin",
                "TOOLCHAINS": str(log),
                "FUZZ_TARGETS": "item_body",
            }
            for _ in range(2):
                result = run_process(
                    ["sh", "-c", script],
                    cwd=root,
                    env=env,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
            [install] = log.read_text().splitlines()
            dated = re.fullmatch(
                r"toolchain install (nightly-\d{4}-\d{2}-\d{2}) --profile minimal", install
            )
            self.assertIsNotNone(dated, install)
            used = {
                line
                for line in (root / "toolchains.used").read_text().splitlines()
                if line.startswith("+")
            }
            self.assertEqual(used, {f"+{dated.group(1)}"})


if __name__ == "__main__":
    unittest.main()
