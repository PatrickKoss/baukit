import importlib.util
import os
import re
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path
from types import SimpleNamespace

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
GATE_SCRIPT = ROOT / "scripts/ci-gate.sh"
FIXTURE_SCRIPT = ROOT / "scripts/generated-fixture-gate.sh"
GATE_PY = ROOT / "templates/common/__strict__/scripts/gate.py"
CI_WORKFLOW = ROOT / ".github/workflows/ci.yml"
TRACE_STEPS = ("trace-suite-link", "trace-web", "trace-platform")
# Deploy tool steps that run outside the `platform` job, mapped to their CI job.
OWN_DEPLOY_JOBS = {
    **dict.fromkeys(TRACE_STEPS, "trace-e2e"),
    "platform-e2e": "platform-e2e",
    "platform-e2e-nodes": "platform-e2e-nodes",
    "models-inductive": "models-inductive",
    "cli-policy-tests": "cli-policy-tests",
    "openapi-breaking": "fast-checks",
}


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


class PassesExcept:
    """A result cache with a pass for every step but one."""

    def __init__(self, missing):
        self.missing = missing

    def lookup(self, name):
        return None if name == self.missing else SimpleNamespace(counts=None)


def queue_flavors():
    text = GATE_SCRIPT.read_text()
    return re.search(r'^fixture_queue_order="([^"]+)"$', text, re.MULTILINE).group(1).split()


def fixture_lane_numbers():
    return sorted(re.findall(r"^step_fixture_(\d+)\(\)", GATE_SCRIPT.read_text(), re.MULTILINE))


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
    tools = {
        tool
        for line in re.findall(r'^\s*baukit_use_tools "\$repo_root" (.+)$', text, re.MULTILINE)
        for tool in line.split()
    }
    return tools | set(re.findall(r"install-deploy-tools\.sh --only ([a-z0-9-]+)\)", text))


def workflow_jobs():
    text = CI_WORKFLOW.read_text().split("\njobs:\n", 1)[1]
    parts = re.split(r"^  ([a-z0-9-]+):\n", text, flags=re.MULTILINE)
    return dict(zip(parts[1::2], parts[2::2], strict=True))


def job_steps(body):
    steps = re.findall(r"^\s+(?:- )?run: scripts/ci-gate\.sh --step (.+)$", body, re.MULTILINE)
    lanes = re.search(r"^        lane: \[(.+)\]$", body, re.MULTILINE)
    names = lanes[1].split(", ") if lanes else []
    return [
        step.replace("${{ matrix.lane }}", name)
        for step in steps
        for name in (names if "matrix.lane" in step else [""])
    ]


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
            "platform_images": ("scripts/platform-images.sh", "deploy/platform/validate.sh"),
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

    def test_steps_whose_python_imports_yaml_use_the_pinned_pyyaml(self):
        checks = {
            "workflows": "check-release-shape.py",
            "scripts_tests": "unittest_runner.py",
            "observability_tests": "count discover",
        }
        for step, check in checks.items():
            with self.subTest(step=step):
                body = step_body(step)
                self.assertIn("use_pyyaml\n", body)
                self.assertLess(body.index("use_pyyaml\n"), body.index(check))

    def test_platform_validate_runs_the_e2e_runner_tests(self):
        text = (ROOT / "deploy/platform/validate.sh").read_text()
        self.assertIn('unittests "$platform_dir/e2e"', text)

    def test_steps_that_run_cargo_tests_count_the_tests_cargo_selects(self):
        bodies = {
            name: step_body(name)
            for name in re.findall(r"^step_(\w+)\(\) \{$", GATE_SCRIPT.read_text(), re.M)
        }
        runners = {name: body for name, body in bodies.items() if "cargo test " in body}
        self.assertTrue(runners)
        for name, body in runners.items():
            with self.subTest(step=name):
                self.assertIn("count cargo-tests ", body)

    def test_every_step_function_exists_for_each_listed_step(self):
        functions = set(re.findall(r"^step_(\w+)\(\)", GATE_SCRIPT.read_text(), re.MULTILINE))
        for step in listed_steps():
            self.assertIn(step.name.replace("-", "_"), functions, step.name)

    def test_only_reaches_the_gate_runner(self):
        result = run_process(
            ["sh", str(GATE_SCRIPT), "--only", "no-such-step", "--plan"],
            capture_output=True,
            text=True,
            check=False,
            cwd=ROOT,
        )
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("gate: --only names unknown steps: no-such-step", result.stderr)

    def test_step_by_hand_points_at_only_and_stays_quiet_under_the_gate_and_ci(self):
        function = re.search(
            r"^uncached_step_note\(\) \{\n.*?^\}\n", GATE_SCRIPT.read_text(), re.M | re.S
        )
        self.assertIsNotNone(function)
        for exported, noted in (("", True), ("BAUKIT_GATE_RUN_ID=run", False), ("CI=true", False)):
            with self.subTest(exported=exported):
                script = "unset BAUKIT_GATE_RUN_ID CI\n"
                script += f"export {exported}\n" if exported else ""
                script += function.group(0) + "uncached_step_note python-lint\n"
                result = run_process(
                    ["sh", "-c", script], capture_output=True, text=True, check=True
                )
                note = "result cache; scripts/ci-gate.sh --only python-lint does"
                self.assertEqual(note in result.stderr, noted, result.stderr)
                self.assertEqual(bool(result.stderr), noted, result.stderr)

    def test_the_queue_holds_every_fixture_flavor_exactly_once(self):
        self.assertCountEqual(queue_flavors(), fixture_script_flavors())

    def test_three_fixture_lanes_share_the_queue(self):
        self.assertEqual(fixture_lane_numbers(), ["1", "2", "3"])
        steps = {step.name: step for step in listed_steps()}
        for number in fixture_lane_numbers():
            step = steps[f"fixture-{number}"]
            self.assertEqual(step.lane, f"fixtures-{number}")
            self.assertIn("fixtures", step.tokens)
            self.assertEqual(step.after, ("fixture-ts-packages", "fixture-cli"))

    def test_parallel_fixture_steps_keep_separate_cargo_build_dirs(self):
        gate = GATE_SCRIPT.read_text()
        step = r"^step_fixture_{}\(\) {{ run_fixture_queue (\S+); }}"
        names = [
            re.search(step.format(number), gate, re.MULTILINE).group(1)
            for number in fixture_lane_numbers()
        ]
        self.assertEqual(len(names), len(set(names)), names)

    def test_fixture_lanes_wait_for_the_fixture_packages_not_ts_check(self):
        steps = {step.name: step for step in listed_steps()}
        packages = steps["fixture-ts-packages"]
        self.assertEqual((packages.lane, packages.after), ("ts", ("ts-install",)))
        self.assertTrue({"fixtures", "native-android"} <= packages.tokens)
        for name in ("fixture-1", "fixture-2", "fixture-3", "native-android"):
            with self.subTest(step=name):
                self.assertEqual(steps[name].after[0], "fixture-ts-packages")
                self.assertNotIn("ts-check", steps[name].after)
        order = [step.name for step in listed_steps() if step.lane == "ts"]
        self.assertLess(order.index("fixture-ts-packages"), order.index("ts-check"))
        self.assertIn(
            "step_fixture_ts_packages() {\n  scripts/build-fixture-ts-packages.sh\n",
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
        for step in ("fixture-1", "fixture-2", "fixture-3"):
            self.assertIn(run_fixture.group(1), steps[step].after)

    def test_fixture_lanes_answer_to_the_fixtures_token(self):
        selected = {step.name for step in listed_steps() if "fixtures" in step.tokens}
        self.assertEqual(
            selected,
            {
                "fixture-1",
                "fixture-2",
                "fixture-3",
                "affected-fixture",
                "fixture-ts-packages",
                "fixture-cli",
                "keycloak-browser",
            },
        )

    def test_the_cli_builds_once_before_the_fixture_lanes(self):
        steps = {step.name: step for step in listed_steps()}
        build = steps["fixture-cli"]
        self.assertEqual((build.lane, build.after, build.mode), ("cli", (), "selected"))
        cli_lane = [step.name for step in listed_steps() if step.lane == "cli"]
        self.assertEqual(cli_lane[0], "fixture-cli")
        text = GATE_SCRIPT.read_text()
        self.assertIn(
            "step_fixture_cli() {\n  cargo build --manifest-path cli/Cargo.toml --bin baukit "
            "--target-dir cli/target\n",
            text,
        )
        run_fixture = re.search(
            r"^run_fixture_flavors\(\) \{\n(?:  .*\n)*?  cli_built (\S+)$", text, re.M
        )
        self.assertIsNotNone(run_fixture)
        for name in ("fixture-1", "fixture-2", "fixture-3"):
            with self.subTest(step=name):
                self.assertIn(run_fixture.group(1), steps[name].after)

    def test_standalone_fixture_steps_stay_callable(self):
        text = GATE_SCRIPT.read_text()
        self.assertIn("step_generated_fixture()", text)
        self.assertIn("step_platform_fixture()", text)

    def test_platform_validate_runs_in_its_own_lane_on_every_run(self):
        step = {step.name: step for step in listed_steps()}["platform-validate"]
        self.assertEqual((step.lane, step.after, step.mode), ("platform-validate", (), "always"))

    def test_platform_e2e_is_its_own_selected_lane(self):
        step = {step.name: step for step in listed_steps()}["platform-e2e"]
        self.assertEqual((step.lane, step.after, step.mode), ("platform-e2e", (), "selected"))
        body = step_body("platform_e2e")
        self.assertIn("--only chainsaw,flux,helm,k3d,kubectl,kustomize,tla2tools\n", body)
        self.assertIn(
            './deploy/platform/e2e/run.sh ${BAUKIT_E2E_SHARD:+--shard "$BAUKIT_E2E_SHARD"}\n',
            body,
        )

    def test_every_step_that_reads_the_run_scope_keeps_it_in_its_cache_key(self):
        load_gate()
        results = sys.modules["gate_results"]
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        covered = results.scoped_steps(settings) | results.never_steps(settings)
        readers = results.scope_reading_steps(GATE_SCRIPT.read_text())
        self.assertIn("rust-tests", readers)
        self.assertEqual(readers - covered, set())

    def test_the_longest_steps_wait_only_for_steps_that_start_at_once(self):
        gate = load_gate()
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        light = gate.light_settings(settings)
        steps = {step.name: step for step in listed_steps()}

        def before(name):
            earlier = set(steps[name].after)
            return earlier.union(*(before(other) for other in earlier))

        for name in (*TRACE_STEPS, "native-android", "fixture-1", "fixture-2", "fixture-3"):
            with self.subTest(step=name):
                waits_for = before(name)
                self.assertIn("fixture-ts-packages", waits_for)
                slow = {other for other in waits_for if not gate.is_light(steps[other], light)}
                self.assertEqual(slow, set())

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

    def test_what_the_mutants_step_imports_from_the_templates_selects_it(self):
        gate = load_gate()
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        shared = gate.shared_paths(settings)
        for name in (
            "caught_mutants",
            "shared_postgres",
            "mutants_cargo",
            "mutants_build",
            "mutants_progress",
        ):
            path = f"templates/backend/scripts/{name}.py"
            with self.subTest(path=path):
                self.assertTrue((ROOT / path).is_file())
                selection = gate.select([path], settings["quality"]["affected"], shared)
                names = {item.step.name for item in gate.plan(listed_steps(), selection)}
                self.assertGreaterEqual(names, {"mutants", "cli-tests"})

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

        build_lanes = {"rust", "cli", "ts", "fixtures-1", "fixtures-2", "fixtures-3", "android"}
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
        own_steps = set(OWN_DEPLOY_JOBS)
        self.assertCountEqual(job_steps(jobs["platform"]), steps - own_steps)
        for step, job in OWN_DEPLOY_JOBS.items():
            if job == step:
                self.assertEqual(job_steps(jobs[job]), [step])
            else:
                self.assertIn(step, job_steps(jobs[job]))

    def test_deploy_tool_steps_run_in_no_other_job(self):
        steps = deploy_tool_steps()
        allowed_jobs = {"platform", *OWN_DEPLOY_JOBS.values()}
        for name, body in workflow_jobs().items():
            if name in allowed_jobs:
                continue
            with self.subTest(job=name):
                self.assertFalse(steps & set(job_steps(body)))

    def test_platform_jobs_cache_tools_on_the_manifest_hash(self):
        key_suffix = "-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('deploy/tools.toml') }}"
        for name in ("platform", *dict.fromkeys(OWN_DEPLOY_JOBS.values())):
            with self.subTest(job=name):
                body = workflow_jobs()[name]
                self.assertIn("path: .tools\n", body)
                key_match = re.search(
                    r"key: deploy-tools(?:-[a-z0-9-]+)?" + re.escape(key_suffix),
                    body,
                )
                self.assertIsNotNone(key_match, body)
                install = re.search(
                    r"run: scripts/install-deploy-tools\.sh(?: --only [a-z0-9,-]+)?\n",
                    body,
                )
                self.assertIsNotNone(install, body)
                self.assertLess(key_match.start(), install.start())
                self.assertLess(install.start(), body.index("--step "))

    def test_platform_e2e_job_runs_only_when_the_plan_selects_it(self):
        body = workflow_jobs()["platform-e2e"]
        self.assertIn("needs: [plan, prep-cli]\n", body)
        self.assertIn("if: needs.plan.outputs.platform_e2e == 'true'\n", body)
        self.assertIn('shard: ["1/4", "2/4", "3/4", "4/4"]\n', body)
        plan_body = workflow_jobs()["plan"]
        self.assertIn("--plan --json", plan_body)
        self.assertIn('platform_e2e = "platform-e2e" in steps', plan_body)
        self.assertNotIn("dorny/paths-filter", CI_WORKFLOW.read_text())

    def test_the_three_node_platform_test_runs_only_for_a_release(self):
        step = {step.name: step for step in listed_steps()}["platform-e2e-nodes"]
        self.assertEqual((step.lane, step.after, step.mode), ("platform-e2e-nodes", (), "selected"))
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        self.assertIn("platform-e2e-nodes", settings["quality"]["tiers"]["release_run_only"])
        body = workflow_jobs()["platform-e2e-nodes"]
        self.assertIn("if: github.event_name == 'schedule'\n", body)

    def test_the_three_node_platform_test_is_keyed_on_the_paths_platform_e2e_reads(self):
        affected = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())["quality"]["affected"]
        for glob, tokens in affected.items():
            if glob.startswith("deploy/"):
                with self.subTest(glob=glob):
                    self.assertEqual("platform-e2e" in tokens, "platform-e2e-nodes" in tokens)

    def test_what_the_trace_scenarios_send_and_call_selects_them(self):
        gate = load_gate()
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        shared = gate.shared_paths(settings)
        for path in (
            "templates/backend/backend/crates/__app__-bin/src/compose.rs",
            "templates/backend/backend/crates/__app__-ports/src/lib.rs",
            "templates/backend/__auth__/backend/crates/__app__-api/src/access.rs",
            "templates/worker/backend/crates/__app__-worker/src/lib.rs",
        ):
            with self.subTest(path=path):
                self.assertTrue((ROOT / path).is_file())
                selection = gate.select([path], settings["quality"]["affected"], shared)
                names = {item.step.name for item in gate.plan(listed_steps(), selection)}
                self.assertGreaterEqual(names, {*TRACE_STEPS, "cli-tests"})

    def test_hosted_ci_runs_every_trace_lane(self):
        lanes = re.search(r"^        lane: \[(.+)\]$", workflow_jobs()["trace-e2e"], re.M)
        suite = (ROOT / "scripts/trace_e2e_suite.py").read_text()
        listed = re.findall(r'^    Lane\(\n        "([^"]+)"', suite, re.M)
        self.assertEqual(lanes.group(1).split(", "), listed)
        self.assertEqual(TRACE_STEPS, tuple(f"trace-{lane}" for lane in listed))
        self.assertEqual(tuple(job_steps(workflow_jobs()["trace-e2e"])), TRACE_STEPS)

    def test_the_trace_steps_run_beside_each_other_under_one_slot(self):
        gate = load_gate()
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        steps = [step for step in listed_steps() if "trace-e2e" in step.tokens]
        self.assertEqual(tuple(step.name for step in steps), TRACE_STEPS)
        self.assertEqual(len({step.lane for step in steps}), len(steps))
        sharing = gate.HostSharing(
            counted=gate.counted_map(settings, {}), slot_groups=gate.slot_group_of(settings)
        )
        for step in steps:
            with self.subTest(step=step.name):
                slots = [(rule.name, rule.group) for rule in sharing.counted_by(step)]
                self.assertEqual(slots, [("docker-heavy", "trace-e2e")])
                lane = step.name.removeprefix("trace-")
                self.assertIn(f"  trace_lane {lane}\n", step_body(step.name.replace("-", "_")))

    def test_the_trace_job_uses_the_toolchain_of_the_other_jobs_and_keeps_its_logs(self):
        jobs = workflow_jobs()
        setup = re.compile(r"- uses: (dtolnay/rust-toolchain@\S+).*\n +with:\n +toolchain: (\S+)")
        self.assertEqual(setup.findall(jobs["trace-e2e"]), setup.findall(jobs["prep-cli"]))
        # A job at its timeout is cancelled, not failed.
        upload = jobs["trace-e2e"].split("- name: Upload logs and traces\n")[1]
        self.assertIn("if: ${{ failure() || cancelled() }}\n", upload)

    def test_every_file_the_trace_scenarios_run_selects_them(self):
        gate = load_gate()
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        steps = listed_steps()
        for path in (
            "scripts/trace_to_tla.py",
            "scripts/build-fixture-ts-packages.sh",
            "scripts/fixture-ts-packages.txt",
            "rust/crates/baukit-suite/examples/suite_hub_stand_in.rs",
            "rust/crates/baukit-suite/examples/membership_hub_stand_in.rs",
            "rust/crates/baukit-jobs/migrations/0001_baukit_jobs.sql",
            "rust/crates/baukit-suite/migrations/001_suite.sql",
            "rust/crates/baukit-erasure/migrations/0001_erasure.sql",
            "templates/backend/__auth__/keycloak/realm-policy.json",
            "scripts/trace_e2e_projects.py",
            "rust/crates/baukit-trace/src/lib.rs",
            "templates/backend/__auth__/scripts/pkce-login.py",
            "templates/backend/backend/Dockerfile.jinja",
            "templates/backend/compose.yaml",
            "templates/backend/__auth__/backend/crates/__app__-api/src/access.rs",
            "templates/worker/backend/crates/__app__-worker/src/lib.rs",
            "templates/platform/backend/crates/__app__-ports/src/platform.rs",
            "cli/src/models/mod.rs",
            "cli/src/tools.rs",
        ):
            with self.subTest(path=path):
                self.assertTrue((ROOT / path).exists())
                selection = gate.select(
                    [path],
                    settings["quality"]["affected"],
                    gate.shared_paths(settings),
                    gate.docs_only_paths(settings),
                )
                self.assertFalse(selection.full, selection.reasons)
                planned = {item.step.name for item in gate.plan(steps, selection)}
                self.assertLessEqual(set(TRACE_STEPS), planned)

    def test_plan_job_derives_platform_and_native_flags_from_gate_plan(self):
        plan_body = workflow_jobs()["plan"]
        self.assertIn("sh scripts/ci-gate.sh --tier release --plan --json", plan_body)
        self.assertIn('sh scripts/ci-gate.sh --affected "$base" --plan --json', plan_body)
        self.assertIn('native_android = "native-android" in steps', plan_body)
        self.assertIn('expo_device = "expo-device" in steps', plan_body)
        flag = re.search(r"trace_e2e = bool\(steps & \{(.+)\}\)\n", plan_body)
        self.assertEqual(flag[1], ", ".join(f'"{step}"' for step in TRACE_STEPS))
        self.assertIn('platform_e2e = "platform-e2e" in steps', plan_body)

    def test_crate_integration_tests_select_the_rust_lane_not_fixtures_fuzz_or_proofs(self):
        gate = load_gate()
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        steps = listed_steps()

        def planned(path):
            selection = gate.select(
                [path],
                settings["quality"]["affected"],
                gate.shared_paths(settings),
                gate.docs_only_paths(settings),
            )
            self.assertFalse(selection.full, selection.reasons)
            return {item.step.name for item in gate.plan(steps, selection)}

        heavy = {
            "fixture-1",
            "fixture-2",
            "fixture-3",
            "fuzz",
            "kani",
            "verus",
            "verus-equivalence",
            "vectors",
        }
        test_only = planned("rust/crates/baukit-egress/tests/host_allowlist.rs")
        self.assertIn("rust-tests", test_only)
        self.assertFalse(test_only & (heavy | {"models", "model-traces"}))
        trace_test = planned("rust/crates/baukit-erasure/tests/keycloak.rs")
        self.assertIn("model-traces", trace_test)
        self.assertFalse(trace_test & heavy)
        self.assertIn("vectors", planned("rust/crates/baukit-events/tests/generated.rs"))
        self.assertTrue(heavy <= planned("rust/crates/baukit-egress/src/lib.rs"))
        self.assertTrue(heavy <= planned("rust/crates/baukit-egress/Cargo.toml"))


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
    def kani_command(self, **env):
        function = re.search(
            r"^step_kani\(\) \{\n.*?^\}\n", GATE_SCRIPT.read_text(), re.M | re.S
        ).group(0)
        stubs = 'workers=4\npython3() { :; }\ncounted() { echo "$*"; }\n'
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
        for packages in ({}, {"BAUKIT_GATE_RUST_PACKAGES": "all"}):
            with self.subTest(packages=packages):
                self.assertEqual(
                    self.kani_command(BAUKIT_GATE_MODE="affected", **packages),
                    "env BAUKIT_GATE_WORKERS=4 python3 scripts/proof_kani.py",
                )

    def test_affected_run_with_a_package_list_verifies_those_crates(self):
        packages = {"BAUKIT_GATE_MODE": "affected", "BAUKIT_GATE_RUST_PACKAGES": "baukit-sync"}
        self.assertEqual(
            self.kani_command(**packages),
            "env BAUKIT_GATE_WORKERS=4 python3 scripts/proof_kani.py --packages baukit-sync",
        )


class FuzzModeTests(unittest.TestCase):
    def fuzz_command(self, **env):
        function = re.search(
            r"^step_fuzz\(\) \{\n.*?^\}\n", GATE_SCRIPT.read_text(), re.M | re.S
        ).group(0)
        stubs = 'workers=4\ncounted() { echo "$*"; }\n'
        script = f"{stubs}{function}step_fuzz"
        result = run_process(
            ["sh", "-c", script],
            capture_output=True,
            text=True,
            check=True,
            env={"PATH": os.environ["PATH"], **env},
        )
        return result.stdout.strip()

    def test_corpus_mode_passes_corpus_only_without_seconds(self):
        self.assertEqual(
            self.fuzz_command(BAUKIT_FUZZ_MODE="corpus", BAUKIT_FUZZ_SECONDS="30"),
            "env BAUKIT_GATE_WORKERS=4 sh scripts/fuzz.sh --corpus-only all",
        )

    def test_timed_mode_passes_seconds_when_set(self):
        self.assertEqual(
            self.fuzz_command(BAUKIT_FUZZ_SECONDS="30"),
            "env BAUKIT_GATE_WORKERS=4 sh scripts/fuzz.sh all 30",
        )


# Plays ruff and shellcheck: names each missing file and each file with the text "unlinted".
FAKE_LINTER = """#!/bin/sh
status=0
for argument; do
  case $argument in *.py | *.sh) ;; *) continue ;; esac
  if [ ! -e "$argument" ] || grep -q unlinted "$argument"; then
    echo "$argument"
    status=1
  fi
done
exit "$status"
"""


class LintFileSelectionTests(unittest.TestCase):
    CLEAN = {
        "old.py": "A = 1\n",
        "kept.py": "A = 1\n",
        "templates/common/old.py": "A = 1\n",
        "templates/common/kept.py": "A = 1\n",
        "templates/common/ruff.toml": "line-length = 100\n",
        "old.sh": "#!/bin/sh\ntrue\n",
        "kept.sh": "#!/bin/sh\ntrue\n",
    }

    def run_lint(self, step, new_files=None, deleted=()):
        functions = re.search(
            r"^[a-z_]+\(\) \{\n[^}]*git ls-files.*?^step_metric_names",
            GATE_SCRIPT.read_text(),
            re.M | re.S,
        )
        script = functions.group(0).removesuffix("step_metric_names")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name, text in self.CLEAN.items():
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_text(text)
            git = ["git", "-C", directory, "-c", "user.name=t", "-c", "user.email=t@t"]
            run_process([*git, "init", "-q"], check=True)
            run_process([*git, "add", "."], check=True)
            run_process([*git, "commit", "-qm", "base"], check=True)
            for name in deleted:
                (root / name).unlink()
            for name, text in (new_files or {}).items():
                (root / name).write_text(text)
            linters = root / ".git/linters"
            linters.mkdir()
            for name in ("ruff", "shellcheck"):
                (linters / name).write_text(FAKE_LINTER)
                (linters / name).chmod(0o755)
            return run_process(
                ["sh", "-euc", f"count() {{ cat >/dev/null; }}\n{script}\nstep_{step}"],
                env={**os.environ, "PATH": f"{linters}:{os.environ['PATH']}"},
                capture_output=True,
                text=True,
                check=False,
                cwd=directory,
                stdin=subprocess.DEVNULL,
            )

    def test_new_files_fail_before_git_add(self):
        cases = {
            "new.py": ("python_lint", "unlinted\n"),
            "templates/common/new.py": ("python_lint", "unlinted\n"),
            "new.sh": ("shell_lint", "unlinted\n"),
        }
        for name, (step, text) in cases.items():
            with self.subTest(name=name):
                result = self.run_lint(step, {name: text})
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(Path(name).name, result.stdout + result.stderr)

    def test_deleted_files_that_git_still_tracks_pass(self):
        cases = {
            "old.py": "python_lint",
            "templates/common/old.py": "python_lint",
            "old.sh": "shell_lint",
        }
        for name, step in cases.items():
            with self.subTest(name=name):
                result = self.run_lint(step, deleted=[name])
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


class RustTestSelectionTests(unittest.TestCase):
    def rust_test_arguments(self, **env):
        stubs = 'workers=4\nassertion_output=$PWD/out\ncounted() { echo "$*"; }\n'
        body = step_body("rust_tests")
        script = f"gate_mode=$BAUKIT_GATE_MODE\n{stubs}run() {{\n{body}}}\nrun"
        with tempfile.TemporaryDirectory() as directory:
            output = run_process(
                ["sh", "-euc", script],
                capture_output=True,
                text=True,
                check=True,
                cwd=directory,
                env={"PATH": os.environ["PATH"], **env},
            ).stdout
        return [line.split("scripts/rust-tests.sh ")[1] for line in output.splitlines()[:1]]

    def test_a_run_of_all_crates_tests_the_workspace(self):
        listed = {"BAUKIT_GATE_RUST_PACKAGES": "baukit-sync baukit-jobs"}
        for env in (
            {"BAUKIT_GATE_MODE": "full", **listed},
            {"BAUKIT_GATE_MODE": "affected"},
            {"BAUKIT_GATE_MODE": "affected", "BAUKIT_GATE_RUST_PACKAGES": "all"},
        ):
            with self.subTest(env=env):
                self.assertEqual(self.rust_test_arguments(**env), ["--workspace"])

    def test_an_affected_run_with_a_package_list_tests_those_crates(self):
        env = {
            "BAUKIT_GATE_MODE": "affected",
            "BAUKIT_GATE_RUST_PACKAGES": "baukit-sync baukit-jobs",
        }
        self.assertEqual(
            self.rust_test_arguments(**env), ["--package baukit-sync --package baukit-jobs"]
        )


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
            "cli/Cargo.lock": {"cli-tests", "fixture-1", "native-android"},
            "rust/fuzz/Cargo.lock": {"fuzz"},
            "rust/verus/Cargo.lock": {"verus"},
            "rust/verus/equivalence/Cargo.lock": {"verus", "verus-equivalence", "proof-mutants"},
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
        typescript = {"ts-check", "fixture-1", "native-android", "platform-e2e"}
        expected = {
            "rust/Cargo.toml": {"rust-tests", "examples-test", "fixture-1", "fuzz", "platform-e2e"},
            "typescript/pnpm-lock.yaml": typescript,
            "typescript/pnpm-workspace.yaml": typescript,
            "typescript/packages/async/package.json": typescript,
            "templates/web/web/package.json": {"cli-tests", "fixture-1"},
            "examples/expo-device-conformance/pnpm-lock.yaml": {"ts-check", "expo-device"},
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

    def test_every_run_checks_the_repository_against_the_baukit_rules(self):
        for path in (
            "CLAUDE.md",
            "docs/guide/jobs.md",
            "rust/crates/baukit-core/tests/integration.rs",
            "typescript/packages/async/src/index.ts",
        ):
            with self.subTest(path=path):
                self.assertIn("baukit-check", self.planned(path))

    def test_hosted_ci_checks_the_repository_whatever_changed(self):
        jobs = workflow_jobs()
        self.assertEqual(
            [name for name in jobs if "baukit-check" in job_steps(jobs[name])], ["baukit-check"]
        )
        self.assertNotRegex(jobs["baukit-check"], r"(?m)^    (if|needs):")

    def test_a_step_that_runs_brings_back_only_cached_steps_that_leave_something_for_it(self):
        with_output = {"ts-install", "ts-check", "fixture-ts-packages", "fixture-cli"}
        after = {step.name: step.after for step in listed_steps()}
        load_gate()
        cached_steps = sys.modules["gate_results"].cached_steps
        for name in after:
            cache = PassesExcept(name)
            brought_back = after.keys() - cached_steps(cache, after).keys() - {name}
            with self.subTest(step=name):
                self.assertLessEqual(brought_back, with_output)

    def test_a_file_a_step_reads_outside_its_lane_selects_the_step(self):
        gradle = "templates/mobile/mobile/scripts/qa"
        packages = "typescript/packages"
        for path, step in (
            ("docs/guide/cli.md", "cli-tests"),
            ("docs/guide/manifest.md", "cli-tests"),
            (".github/workflows/nightly.yml", "cli-tests"),
            (".github/workflows/release.yml", "cli-tests"),
            ("rust/Cargo.toml", "openapi-breaking"),
            ("models/JobLease/JobLease.tla", "proof-mutants"),
            (f"{gradle}/build-cache.init.gradle", "expo-device"),
            (f"{gradle}/native-jobs.init.gradle", "expo-device"),
            (f"{gradle}/build-android.sh", "apk-bundle"),
            (f"{gradle}/build-android.sh", "native-android"),
            (f"{packages}/type-guards/src/index.ts", "model-traces"),
            (f"{packages}/async/src/index.ts", "twin-diff"),
            (f"{packages}/trace-validation/src/index.ts", "twin-diff"),
            (f"{packages}/type-guards/src/index.ts", "twin-diff"),
        ):
            with self.subTest(path=path, step=step):
                self.assertTrue((ROOT / path).is_file())
                self.assertIn(step, self.planned(path))

    def test_every_script_under_deploy_and_examples_selects_ts_check(self):
        listing = run_process(
            ["git", "ls-files", "deploy", "examples"],
            capture_output=True,
            text=True,
            check=True,
            cwd=ROOT,
        ).stdout.splitlines()
        scripts = [path for path in listing if re.search(r"\.[cm]?[jt]sx?$", path)]
        self.assertIn("deploy/platform/e2e/echo/requests.js", scripts)
        for path in scripts:
            with self.subTest(path=path):
                planned = self.planned(path)
                self.assertTrue(planned is None or "ts-check" in planned, planned)


class CacheProbeTests(unittest.TestCase):
    """Steps that build sources which don't select them key on those sources through a probe."""

    def probe_output(self, name, edit=None):
        cache = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())["quality"]["cache"]
        command = cache["probes"][name]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for path in command.split("HEAD:")[1:]:
                (root / path.strip()).mkdir()
                (root / path.strip() / "file").write_text("before")
            if edit:
                (root / edit).write_text("after")
            git = ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid"]
            for arguments in (["init", "-q"], ["add", "-A"], ["commit", "-qm", "sources"]):
                run_process([*git, *arguments], cwd=root, check=True, capture_output=True)
            return run_process(
                ["sh", "-c", command], cwd=root, check=True, capture_output=True, text=True
            ).stdout

    def test_a_changed_source_changes_the_keys_of_the_steps_that_build_it(self):
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        step_probes = settings["quality"]["cache"]["step_probes"]
        for step in ("platform-e2e", "platform-e2e-nodes", "release-diff"):
            self.assertIn("product-sources", step_probes[step])
        before = self.probe_output("product-sources")
        self.assertEqual(self.probe_output("product-sources"), before)
        for folder in ("cli", "rust", "templates", "typescript"):
            with self.subTest(folder=folder):
                self.assertNotEqual(self.probe_output("product-sources", f"{folder}/file"), before)

    def test_the_steps_that_compare_with_the_last_release_key_on_its_tag(self):
        settings = tomllib.loads((ROOT / "scripts/ci-gate.toml").read_text())
        for step in ("openapi-breaking", "release-diff"):
            with self.subTest(step=step):
                probes = settings["quality"]["cache"]["step_probes"][step]
                self.assertIn("previous-release", probes)


if __name__ == "__main__":
    unittest.main()
