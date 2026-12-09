import importlib.util
import os
import re
import shutil
import stat
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
GATE_SCRIPT = ROOT / "scripts/ci-gate.sh"
FIXTURE_SCRIPT = ROOT / "scripts/generated-fixture-gate.sh"
GATE_PY = ROOT / "templates/common/__strict__/scripts/gate.py"
CI_WORKFLOW = ROOT / ".github/workflows/ci.yml"
# Deploy tool steps that run in a CI job of their own, named after the step.
OWN_DEPLOY_JOBS = ("platform-e2e", "kyverno-policies", "cli-policy-tests")


def load_gate():
    sys.path.insert(0, str(ROOT / "templates/common/scripts"))
    sys.path.insert(0, str(GATE_PY.parent))
    spec = importlib.util.spec_from_file_location("template_gate", GATE_PY)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def listed_steps():
    output = run_process(
        ["sh", str(GATE_SCRIPT), "--list-steps"],
        capture_output=True,
        text=True,
        check=True,
        cwd=ROOT,
    ).stdout
    return load_gate().parse_steps(output)


def shard_flavors():
    text = GATE_SCRIPT.read_text()
    shards = dict(re.findall(r'^fixture_shard_(\d+)="([^"]+)"$', text, re.MULTILINE))
    return {number: flavors.split() for number, flavors in shards.items()}


def fixture_script_flavors():
    text = FIXTURE_SCRIPT.read_text()
    flavors = re.search(r"^flavors=\(([^)]*)\)", text, re.MULTILINE)
    return flavors.group(1).split()


def step_body(name):
    pattern = rf"^step_{name}\(\) \{{\n(.*?)^\}}"
    match = re.search(pattern, GATE_SCRIPT.read_text(), re.MULTILINE | re.DOTALL)
    return match.group(1) if match else ""


def required_tools(script):
    text = (ROOT / script).read_text()
    match = re.search(r'^\s*baukit_use_tools "\$repo_root" (.+)$', text, re.MULTILINE)
    tools = set(match.group(1).split()) if match else set()
    return tools | set(re.findall(r"install-deploy-tools\.sh --only ([a-z0-9-]+)\)", text))


def workflow_jobs():
    text = CI_WORKFLOW.read_text().split("\njobs:\n", 1)[1]
    parts = re.split(r"^  ([a-z0-9-]+):\n", text, flags=re.MULTILINE)
    return dict(zip(parts[1::2], parts[2::2], strict=True))


def job_steps(body):
    return re.findall(r"^\s+(?:- )?run: scripts/ci-gate\.sh --step (\S+)$", body, re.MULTILINE)


def path_filter(body, name):
    block = re.search(rf"^ {{12}}{name}:\n((?: {{14}}- .+\n)+)", body, re.MULTILINE)
    return re.findall(r"- '([^']+)'", block.group(1)) if block else []


def deploy_tool_steps():
    return {
        step.name
        for step in listed_steps()
        if "scripts/install-deploy-tools.sh" in step_body(step.name.replace("-", "_"))
    }


class CiGateTests(unittest.TestCase):
    def test_deploy_steps_install_the_pinned_tools_their_scripts_use(self):
        cases = {
            "platform_validate": ("deploy/platform/validate.sh", "deploy/platform/e2e/run.sh"),
            "observability_rules": ("deploy/observability/lint/check-rules.sh",),
            "platform_images": ("scripts/platform-images.sh",),
            "kyverno_policies": ("scripts/kyverno-policies.sh", "deploy/platform/validate.sh"),
        }
        for step, scripts in cases.items():
            with self.subTest(step=step):
                body = step_body(step)
                install = re.search(r"scripts/install-deploy-tools\.sh --only (\S+)", body)
                self.assertIsNotNone(install, body)
                self.assertLess(install.start(), body.index(scripts[0].removeprefix("./")))
                tools = set().union(*(required_tools(script) for script in scripts))
                self.assertTrue(all(required_tools(script) for script in scripts), scripts)
                self.assertEqual(set(install.group(1).split(",")), tools)

    def test_platform_validate_runs_the_e2e_runner_tests(self):
        text = (ROOT / "deploy/platform/validate.sh").read_text()
        self.assertIn('unittest discover -s "$platform_dir/e2e"', text)

    def test_every_step_function_exists_for_each_listed_step(self):
        functions = set(re.findall(r"^step_(\w+)\(\)", GATE_SCRIPT.read_text(), re.MULTILINE))
        for step in listed_steps():
            self.assertIn(step.name.replace("-", "_"), functions, step.name)

    def test_shards_cover_every_fixture_flavor_exactly_once(self):
        assigned = [flavor for flavors in shard_flavors().values() for flavor in flavors]
        self.assertCountEqual(assigned, fixture_script_flavors())

    def test_each_shard_has_its_own_step_and_lane(self):
        steps = {step.name: step for step in listed_steps()}
        for number in shard_flavors():
            step = steps[f"fixture-{number}"]
            self.assertEqual(step.lane, f"fixtures-{number}")
            self.assertIn("fixtures", step.tokens)
            self.assertEqual(step.after, ("fixture-ts-packages",))

    def test_parallel_fixture_steps_keep_separate_cargo_build_dirs(self):
        gate = GATE_SCRIPT.read_text()
        step = r"^step_fixture_{}\(\) {{ run_fixture_flavors \S+ (\S+); }}"
        names = [
            re.search(step.format(number), gate, re.MULTILINE).group(1)
            for number in shard_flavors()
        ]
        mcp = (ROOT / "scripts/mcp-remote-fixture.sh").read_text()
        names.append(re.search(r"BAUKIT_FIXTURE_BUILD_NAME=(\S+)", mcp).group(1))
        self.assertEqual(len(names), len(set(names)), names)

    def test_fixture_lanes_wait_for_the_fixture_packages_not_ts_check(self):
        steps = {step.name: step for step in listed_steps()}
        packages = steps["fixture-ts-packages"]
        self.assertEqual((packages.lane, packages.after), ("ts", ("ts-install",)))
        self.assertTrue({"fixtures", "mcp-fixture", "native-android"} <= packages.tokens)
        for name in ("fixture-1", "fixture-2", "mcp-fixture", "native-android"):
            with self.subTest(step=name):
                self.assertEqual(steps[name].after, ("fixture-ts-packages",))
        order = [step.name for step in listed_steps() if step.lane == "ts"]
        self.assertLess(order.index("fixture-ts-packages"), order.index("ts-check"))
        self.assertIn(
            "step_fixture_ts_packages() { scripts/build-fixture-ts-packages.sh; }",
            GATE_SCRIPT.read_text(),
        )

    def test_steps_that_skip_their_typescript_build_wait_for_the_step_that_builds_it(self):
        steps = {step.name: step for step in listed_steps()}
        text = GATE_SCRIPT.read_text()
        marker = r"\(\) \{\n  typescript_built (\S+)$"
        for name, builder in re.findall(r"^step_(\w+)" + marker, text, re.M):
            step = name.replace("_", "-")
            with self.subTest(step=step):
                self.assertIn(builder, steps[step].after)
        run_fixture = re.search(r"^run_fixture_flavors" + marker, text, re.M)
        self.assertIsNotNone(run_fixture)
        for step in ("fixture-1", "fixture-2"):
            self.assertIn(run_fixture.group(1), steps[step].after)

    def test_fixture_lanes_answer_to_the_fixtures_token(self):
        selected = {step.name for step in listed_steps() if "fixtures" in step.tokens}
        self.assertEqual(
            selected,
            {"fixture-1", "fixture-2", "affected-fixture", "fixture-ts-packages"},
        )

    def test_standalone_fixture_steps_stay_callable(self):
        text = GATE_SCRIPT.read_text()
        self.assertIn("step_generated_fixture()", text)
        self.assertIn("step_platform_fixture()", text)

    def test_platform_e2e_is_its_own_selected_lane(self):
        step = {step.name: step for step in listed_steps()}["platform-e2e"]
        self.assertEqual((step.lane, step.after, step.mode), ("platform-e2e", (), "selected"))
        text = GATE_SCRIPT.read_text()
        self.assertIn("step_platform_e2e() {\n", text)
        self.assertIn(
            "--only chainsaw,flux,helm,k3d,kubectl,kustomize,tla2tools\n"
            "  ./deploy/platform/e2e/run.sh\n}",
            text,
        )

    def test_every_step_that_reads_the_run_scope_keeps_it_in_its_cache_key(self):
        load_gate()
        results = sys.modules["gate_results"]
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        covered = results.scoped_steps(settings) | results.never_steps(settings)
        readers = results.scope_reading_steps(GATE_SCRIPT.read_text())
        self.assertIn("rust-tests", readers)
        self.assertEqual(readers - covered, set())

    def test_platform_e2e_runs_for_deploy_changes_but_not_for_rust_changes(self):
        gate = load_gate()
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        affected = settings["quality"]["affected"]
        shared = gate.shared_paths(settings)

        def planned(path):
            selection = gate.select([path], affected, shared)
            return {item.step.name for item in gate.plan(listed_steps(), selection)}

        self.assertIn("platform-e2e", planned("deploy/platform/kyverno/policies.yaml"))
        self.assertIn("platform-e2e", planned("deploy/chart/baukit-app/values.yaml"))
        self.assertNotIn("platform-e2e", planned("rust/crates/baukit-core/src/lib.rs"))

    def test_policy_changes_select_the_kyverno_lane_and_rebuild_only_what_embeds_them(self):
        gate = load_gate()
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        affected = settings["quality"]["affected"]
        shared = gate.shared_paths(settings)
        steps = listed_steps()

        def planned(path):
            selection = gate.select([path], affected, shared)
            # The fixture lanes need the fixture packages, which build in the ts lane.
            return {
                item.step.lane
                for item in gate.plan(steps, selection)
                if item.step.mode == "selected" and item.step.name != "fixture-ts-packages"
            }

        def planned_steps(path):
            selection = gate.select([path], affected, shared)
            return {item.step.name for item in gate.plan(steps, selection)}

        build_lanes = {"rust", "cli", "ts", "fixtures-1", "fixtures-2", "mcp", "android"}
        for path in (
            "deploy/platform/lint/ci-policies/run_cluster_policies.py",
            "deploy/platform/kyverno-policies/tests/require-probes/kyverno-test.yaml",
        ):
            with self.subTest(path=path):
                lanes = planned(path)
                self.assertIn("kyverno", lanes)
                self.assertFalse(lanes & build_lanes, lanes)
        # The CLI embeds these for `baukit policy check`, so they rebuild it but not the
        # Rust workspace or the TypeScript packages.
        for path in (
            "deploy/platform/kyverno-policies/policies/require-probes.yaml",
            "deploy/platform/lint/ci-policies/bundle/bundle-pdb-for-replicated.yaml",
        ):
            with self.subTest(path=path):
                lanes = planned(path)
                self.assertTrue({"kyverno", "cli"} <= lanes, lanes)
                self.assertFalse(lanes & {"rust", "ts"}, lanes)
                self.assertIn("fixture-ts-packages", planned_steps(path))
        self.assertIn(
            "platform-e2e", planned("deploy/platform/kyverno-policies/kustomization.yaml")
        )
        self.assertIn("kyverno", planned("deploy/chart/baukit-app/values.yaml"))
        self.assertNotIn("kyverno", planned("rust/crates/baukit-core/src/lib.rs"))

    def test_ci_matrix_covers_the_same_flavors(self):
        matrix = re.findall(r"^\s+- flavor: (\S+)$", CI_WORKFLOW.read_text(), re.MULTILINE)
        self.assertCountEqual(matrix, fixture_script_flavors())

    def test_platform_job_runs_every_deploy_tool_step_except_e2e(self):
        steps = deploy_tool_steps()
        self.assertTrue({"platform-validate", "observability-rules", "platform-e2e"} <= steps)
        jobs = workflow_jobs()
        own_jobs = set(OWN_DEPLOY_JOBS)
        self.assertCountEqual(job_steps(jobs["platform"]), steps - own_jobs)
        for step in own_jobs:
            self.assertEqual(job_steps(jobs[step]), [step])

    def test_deploy_tool_steps_run_in_no_other_job(self):
        steps = deploy_tool_steps()
        for name, body in workflow_jobs().items():
            if name in ("platform", *OWN_DEPLOY_JOBS):
                continue
            with self.subTest(job=name):
                self.assertFalse(steps & set(job_steps(body)))

    def test_platform_jobs_cache_tools_on_the_manifest_hash(self):
        key = (
            "key: deploy-tools-${{ runner.os }}-${{ runner.arch }}-"
            "${{ hashFiles('deploy/tools.toml') }}"
        )
        for name in ("platform", *OWN_DEPLOY_JOBS):
            with self.subTest(job=name):
                body = workflow_jobs()[name]
                self.assertIn("path: .tools\n", body)
                self.assertIn(key, body)
                install = body.index("run: scripts/install-deploy-tools.sh\n")
                self.assertLess(body.index(key), install)
                self.assertLess(install, body.index("--step "))

    def test_platform_e2e_job_runs_only_when_the_platform_filter_matches(self):
        body = workflow_jobs()["platform-e2e"]
        self.assertIn("needs: native-changes\n", body)
        self.assertIn("if: needs.native-changes.outputs.platform == 'true'\n", body)
        self.assertIn(
            "platform: ${{ steps.filter.outputs.platform }}", workflow_jobs()["native-changes"]
        )

    def test_platform_filter_matches_the_paths_that_select_platform_e2e(self):
        gate = load_gate()
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        globs = path_filter(workflow_jobs()["native-changes"], "platform")
        mapped = [
            glob
            for glob, tokens in settings["quality"]["affected"].items()
            if "platform-e2e" in tokens
        ]
        self.assertEqual(globs, gate.shared_paths(settings) + mapped)

    def test_path_filter_parser_reads_only_the_named_block(self):
        body = (
            "            mobile:\n              - 'cli/**'\n"
            "            platform:\n              - 'deploy/**'\n              - 'scripts/**'\n"
        )
        self.assertEqual(path_filter(body, "platform"), ["deploy/**", "scripts/**"])
        self.assertEqual(path_filter(body, "missing"), [])


FAKE_WRAPPER = """#!/bin/sh
touch "$(dirname "$0")/{name}.used"
exec "$@"
"""
GATE_VARIABLES = ("RUSTC_WRAPPER", "CARGO_TARGET_DIR", "CARGO_BUILD_RUSTC_WRAPPER")


class ProofMutantsBaseTests(unittest.TestCase):
    def proof_mutants_base(self, **env):
        function = re.search(
            r"^step_proof_mutants\(\) \{\n.*?^\}\n", GATE_SCRIPT.read_text(), re.M | re.S
        ).group(0)
        script = f'run_proof_mutants() {{ echo "$*"; }}\n{function}step_proof_mutants'
        with tempfile.TemporaryDirectory() as directory:
            git = ["git", "-C", directory, "-c", "user.name=t", "-c", "user.email=t@t"]
            run_process([*git, "init", "-q"], check=True)
            run_process([*git, "commit", "-q", "--allow-empty", "-m", "base"], check=True)
            run_process([*git, "update-ref", "refs/remotes/origin/main", "HEAD"], check=True)
            base = run_process(
                [*git, "rev-parse", "HEAD"], capture_output=True, text=True, check=True
            ).stdout.strip()
            run_process([*git, "commit", "-q", "--allow-empty", "-m", "branch"], check=True)
            result = run_process(
                ["sh", "-c", script],
                capture_output=True,
                text=True,
                check=False,
                cwd=directory,
                env={"PATH": os.environ["PATH"], **env},
            )
        return result, base

    def test_proof_mutants_without_a_base_compares_with_the_origin_main_merge_base(self):
        for env in ({}, {"BAUKIT_GATE_BASE": ""}):
            result, base = self.proof_mutants_base(**env)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), f"--changed-since {base}")

    def test_proof_mutants_prefers_the_given_base(self):
        result, _ = self.proof_mutants_base(BAUKIT_GATE_BASE="abc123")
        self.assertEqual(result.stdout.strip(), "--changed-since abc123")


class KaniSelectionTests(unittest.TestCase):
    def kani_crates(self, **env):
        function = re.search(
            r"^step_kani\(\) \{\n.*?^\}\n", GATE_SCRIPT.read_text(), re.M | re.S
        ).group(0)
        stubs = (
            "python3() { :; }\n"
            "kani_crates() { printf 'baukit-core\\nbaukit-sync\\n'; }\n"
            'run_kani() { echo "$*"; }\n'
        )
        script = f"gate_mode=${{BAUKIT_GATE_MODE:-full}}\n{stubs}{function}step_kani"
        result = run_process(
            ["sh", "-c", script],
            capture_output=True,
            text=True,
            check=True,
            env={"PATH": os.environ["PATH"], **env},
        )
        return result.stdout.strip()

    def test_affected_run_without_a_package_list_verifies_every_crate(self):
        # gate.py fills BAUKIT_GATE_RUST_PACKAGES only for a `backend` lane, which baukit lacks.
        self.assertEqual(self.kani_crates(BAUKIT_GATE_MODE="affected"), "baukit-core baukit-sync")

    def test_affected_run_with_a_package_list_verifies_those_crates(self):
        packages = {"BAUKIT_GATE_MODE": "affected", "BAUKIT_GATE_RUST_PACKAGES": "baukit-sync"}
        self.assertEqual(self.kani_crates(**packages), "baukit-sync")


class SelectionTests(unittest.TestCase):
    def planned(self, path):
        gate = load_gate()
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        selection = gate.select(
            [path],
            settings["quality"]["affected"],
            gate.shared_paths(settings),
            gate.docs_only_paths(settings),
        )
        if selection.full:
            return None
        return {item.step.name for item in gate.plan(listed_steps(), selection)}

    def test_each_lockfile_selects_its_workspace(self):
        expected = {
            "rust/Cargo.lock": {"rust-tests", "suite-features", "fuzz", "kani", "migrations"},
            "cli/Cargo.lock": {"cli-tests", "fixture-1", "mcp-fixture", "native-android"},
            "rust/fuzz/Cargo.lock": {"fuzz"},
            "rust/verus/Cargo.lock": {"verus"},
            "rust/verus/equivalence/Cargo.lock": {"verus", "proof-mutants"},
            "examples/minimal-api/Cargo.lock": {"examples-test"},
        }
        for path, steps in expected.items():
            with self.subTest(path=path):
                planned = self.planned(path)
                self.assertIsNotNone(planned)
                self.assertLessEqual(steps, planned)
        self.assertNotIn("cli-tests", self.planned("rust/fuzz/Cargo.lock"))

    def test_unmapped_paths_under_shared_globs_still_run_the_full_gate(self):
        for path in (
            "scripts/ci-gate.sh",
            ".github/workflows/ci.yml",
            "package.json",
            "pnpm-lock.yaml",
            "templates/backend/backend/Cargo.lock",
        ):
            with self.subTest(path=path):
                self.assertIsNone(self.planned(path))

    def test_manifests_select_every_lane_that_installs_them(self):
        typescript = {"ts-check", "fixture-1", "mcp-fixture", "native-android", "platform-e2e"}
        expected = {
            "rust/Cargo.toml": {"rust-tests", "examples-test", "fixture-1", "fuzz", "platform-e2e"},
            "typescript/pnpm-lock.yaml": typescript,
            "typescript/pnpm-workspace.yaml": typescript,
            "typescript/packages/async/package.json": typescript,
            "templates/web/web/package.json": {"cli-tests", "fixture-1", "mcp-fixture"},
            "examples/expo-sqlite-conformance/pnpm-lock.yaml": {"ts-check", "expo-sqlite"},
            "renovate.json": set(),
        }
        for path, steps in expected.items():
            with self.subTest(path=path):
                planned = self.planned(path)
                self.assertIsNotNone(planned)
                self.assertLessEqual(steps, planned)

    def test_docs_paths_under_shared_globs_select_fast_checks_only(self):
        for path in ("docs/migrations/generic-ports.md", "deploy/smoke/README.md"):
            with self.subTest(path=path):
                planned = self.planned(path)
                self.assertIsNotNone(planned)
                self.assertFalse({"rust-tests", "cli-tests", "ts-check"} & planned)

    def test_baukit_files_the_cli_reads_select_cli_tests(self):
        literal = re.compile(r"(?:\.\./)+((?:rust|typescript)/[\w./-]+\.\w+)")
        sources = [ROOT / "cli/build.rs", *(ROOT / "cli").glob("src/**/*.rs")]
        sources += (ROOT / "cli").glob("tests/**/*.rs")
        paths = {path for source in sources for path in literal.findall(source.read_text())}
        paths |= {
            "rust/crates/baukit-auth/migrations/0001_x.sql",
            "rust/crates/baukit-egress/src/lib.rs",
            "typescript/packages/async/package.json",
        }
        self.assertIn("typescript/pnpm-lock.yaml", paths)
        for path in sorted(paths):
            with self.subTest(path=path):
                planned = self.planned(path)
                self.assertTrue(planned is None or "cli-tests" in planned, planned)

    def test_unread_markdown_selects_fast_checks_only(self):
        for path in (
            "rust/crates/baukit-core/CHANGELOG.md",
            "typescript/packages/async/CHANGELOG.md",
            "cli/CHANGELOG.md",
            "deploy/platform/kyverno/README.md",
            "deploy/platform/CHANGELOG.md",
        ):
            with self.subTest(path=path):
                planned = self.planned(path)
                self.assertIsNotNone(planned)
                always = {step.name for step in listed_steps() if step.mode == "always"}
                self.assertLessEqual(planned, always)

    def test_markdown_a_step_reads_keeps_its_lanes(self):
        for path, step in (
            ("rust/crates/baukit-core/README.md", "rust-tests"),
            ("typescript/packages/async/README.md", "ts-check"),
        ):
            with self.subTest(path=path):
                planned = self.planned(path)
                self.assertTrue(planned is None or step in planned, planned)

    def test_workflow_files_select_the_steps_they_call(self):
        self.assertLessEqual(
            {"fuzz", "kani", "proof-mutants"}, self.planned(".github/workflows/nightly.yml")
        )
        self.assertIn("ts-check", self.planned(".github/workflows/release.yml"))


class RustcWrapperTests(unittest.TestCase):
    """Runs the gate's rust-check step on a one-file crate under a cargo config naming kache."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        (self.root / "scripts").mkdir()
        shutil.copy(GATE_SCRIPT, self.root / "scripts/ci-gate.sh")
        crate = self.root / "rust"
        (crate / "src").mkdir(parents=True)
        (crate / "Cargo.toml").write_text(
            '[package]\nname = "wrapper-probe"\nversion = "0.1.0"\nedition = "2021"\n'
        )
        (crate / "src/lib.rs").write_text("//! Probe.\npub fn probe() {}\n")
        self.bin = self.root / "bin"
        self.bin.mkdir()
        for name in ("sccache", "kache"):
            self.write_wrapper(name)
        (self.root / ".cargo").mkdir()
        (self.root / ".cargo/config.toml").write_text(
            f'[build]\nrustc-wrapper = "{self.bin / "kache"}"\n'
        )

    def write_wrapper(self, name):
        wrapper = self.bin / name
        wrapper.write_text(FAKE_WRAPPER.format(name=name))
        wrapper.chmod(0o755)

    def run_step(self, step, wrapper=None):
        environment = {k: v for k, v in os.environ.items() if k not in GATE_VARIABLES}
        if wrapper is not None:
            environment["RUSTC_WRAPPER"] = wrapper
        environment["PATH"] = f"{self.bin}{os.pathsep}{environment.get('PATH', '')}"
        return run_process(
            ["sh", "scripts/ci-gate.sh", "--step", step],
            capture_output=True,
            text=True,
            cwd=self.root,
            env=environment,
            timeout=600,
        )

    def test_step_builds_with_the_named_wrapper_over_the_cargo_config_wrapper(self):
        result = self.run_step("rust-check", wrapper="sccache")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.bin / "sccache.used").exists())
        self.assertFalse((self.bin / "kache.used").exists())

    def test_an_unset_wrapper_builds_without_one_even_with_sccache_on_path(self):
        result = self.run_step("rust-check")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.bin / "sccache.used").exists())
        self.assertFalse((self.bin / "kache.used").exists())

    def test_read_only_target_files_fail_the_step_before_cargo_runs(self):
        stale = self.root / "rust/target/debug/deps/libprobe.rmeta"
        stale.parent.mkdir(parents=True)
        stale.write_text("")
        stale.chmod(stat.S_IRUSR)
        result = self.run_step("rust-check", wrapper="sccache")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("rust/target holds read-only build outputs", result.stderr)
        self.assertIn("rm -rf rust/target", result.stderr)
        self.assertFalse((self.bin / "sccache.used").exists())

    def test_kache_builds_over_its_own_read_only_target_files(self):
        stale = self.root / "rust/target/debug/.kache-probe"
        stale.parent.mkdir(parents=True)
        stale.write_text("")
        stale.chmod(stat.S_IRUSR)
        result = self.run_step("rust-check", wrapper=str(self.bin / "kache"))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.bin / "kache.used").exists())


if __name__ == "__main__":
    unittest.main()
