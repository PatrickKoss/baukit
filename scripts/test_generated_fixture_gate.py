from __future__ import annotations

import os
import re
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

from process_runner import run_process, start_process

GATE = Path(__file__).resolve().parents[1] / "scripts" / "generated-fixture-gate.sh"
BRANCHES = GATE.with_name("fixture-branches.sh")
MISE_CALL = re.compile(r"(?:^|[\s(&;])mise\s")


class FixtureMiseScopeTests(unittest.TestCase):
    def test_every_mise_call_stops_at_the_fixture_parent(self):
        code = [line for line in GATE.read_text().splitlines() if not line.lstrip().startswith("#")]
        calls = [line for line in code if MISE_CALL.search(line)]
        self.assertTrue(calls)
        for line in calls:
            with self.subTest(line=line.strip()):
                self.assertIn('MISE_CEILING_PATHS="$mise_ceiling" mise ', line)

    def test_ceiling_is_the_directory_that_holds_the_fixture(self):
        self.assertIn('mise_ceiling="$fixture_parent/$flavor"', GATE.read_text())
        self.assertIn('fixture="$fixture_parent/$flavor/$name"', GATE.read_text())


class FixtureTargetDirTests(unittest.TestCase):
    """Backends share one cargo build dir, and keep their own target dir for final binaries."""

    def setUp(self):
        self.code = [
            line.strip()
            for line in GATE.read_text().splitlines()
            if not line.lstrip().startswith("#")
        ]
        self.loop_start = self.code.index('for flavor in "${flavors[@]}"; do')

    def test_each_flavor_is_claimed_from_the_queue_before_it_runs(self):
        self.assertEqual(
            self.code[self.loop_start + 1], 'claim_fixture_flavor "$flavor" || continue'
        )

    def test_the_shared_build_dir_is_prepared_before_the_flavor_loop(self):
        self.assertIn(". scripts/fixture-cargo.sh", self.code)
        self.assertLess(self.code.index("prepare_fixture_build_dir"), self.loop_start)

    def test_every_backend_cargo_call_uses_the_shared_build_dir(self):
        cli_build = (
            "cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target"
        )
        self.assertEqual([line for line in self.code if line.startswith("cargo ")], [cli_build])
        cargo_calls = [line for line in self.code if line.startswith("fixture_cargo ")]
        self.assertTrue(cargo_calls)
        for line in cargo_calls:
            with self.subTest(line=line):
                self.assertNotIn("--target-dir", line)
                self.assertNotIn("CARGO_TARGET_DIR", line)

    def test_no_shared_target_dir_mixes_final_binaries_of_different_backends(self):
        self.assertFalse([line for line in self.code if "CARGO_TARGET_DIR=" in line])


class FixtureTraceTests(unittest.TestCase):
    """The platform flavors validate a trace run of their backend."""

    def setUp(self):
        self.code = GATE.read_text()

    def test_the_platform_block_runs_the_fixture_gate_scenario(self):
        start = self.code.index('if [[ "$flavor" == platform* ]]; then')
        block = self.code[start : self.code.index("\n    fi\n", start)]
        self.assertIn('scripts/trace-e2e.sh run "$fixture"', block)
        self.assertIn("fixture-gate", block)
        self.assertNotIn("||", block[block.index("scripts/trace-e2e.sh") :])

    def test_tla2tools_is_installed_before_the_flavor_loop(self):
        install = self.code.index("scripts/install-deploy-tools.sh --only tla2tools")
        self.assertLess(install, self.code.index('for flavor in "${flavors[@]}"; do'))


class FixtureSubsetFlavorTests(unittest.TestCase):
    """Exact-subset and diff-deduped flavors prove coverage against their covering superset."""

    def setUp(self):
        self.code = GATE.read_text()

    def flavor_case(self, flavor):
        loop = self.code[self.code.index('for flavor in "${flavors[@]}"; do') :]
        return re.search(rf"^\s+{re.escape(flavor)}\) (.*);;$", loop, re.MULTILINE).group(1)

    def test_exact_subset_diff_dedup_and_full_superset_flavor_matrix(self):
        exact = re.findall(
            r"^\s+([a-z|-]+)\) .*tests_in=(\S+) tests_mode=exact ;;$", self.code, re.MULTILINE
        )
        self.assertCountEqual(
            exact, [("backend", "combined"), ("web", "combined"), ("mobile", "combined")]
        )
        web_exact = re.findall(
            r"^\s+([a-z|-]+)\) .*tests_in=(\S+) tests_mode=web-exact ;;$",
            self.code,
            re.MULTILINE,
        )
        self.assertCountEqual(web_exact, [("platform", "auth")])
        diff_dedup = re.findall(
            r"^\s+([a-z|-]+)\) .*tests_in=(\S+) tests_mode=diff ;;$", self.code, re.MULTILINE
        )
        self.assertCountEqual(
            diff_dedup,
            [
                ("mobile-pwa-auth", "auth"),
                ("mcp", "auth"),
                ("clerk|workos", "auth"),
                ("platform-standalone", "combined"),
            ],
        )
        for full_superset in (
            "combined",
            "auth",
            "mobile-pwa",
            "mobile-pwa-clerk|mobile-pwa-workos",
        ):
            self.assertNotIn("tests_in=", self.flavor_case(full_superset))
        self.assertEqual(
            self.flavor_case("combined").split("; ")[0], "flags=(--backend --mobile --web)"
        )
        self.assertIn('if [[ "${BAUKIT_FIXTURE_FULL_TESTS:-0}" == 1 ]]; then', self.code)

    def test_the_covering_tree_is_generated_with_superset_flags_and_diffed(self):
        start = self.code.index('if [[ -n "$tests_in" ]]; then')
        block = self.code[start : self.code.index("\n    fi\n", start)]
        self.assertIn('covering_flags_for "$tests_in"', block)
        self.assertIn('baukit new "$name" "${covering_flags[@]}" \\\n', block)
        self.assertIn('--port-offset "$(flavor_port_offset "$flavor")" --dir "$covering"', block)
        self.assertIn(
            'diff -r -x privacy-manifest.json -x qa "$fixture/$client" "$covering/$name/$client"',
            block,
        )
        self.assertIn('diff -r "$fixture/web" "$covering/$name/web"', block)
        self.assertIn(
            'plan_fixture_diff_tests "$fixture" "$covering/$name" "$name" "$mcp" "$plan_file"',
            block,
        )
        self.assertNotIn("||", block)

    def test_every_suite_is_guarded_by_per_client_tests_mode(self):
        guards = {
            "fixture_backend_tests\n": 'if [[ "$backend_tests_mode" == full ]]; then',
            'web" run test:coverage': 'if [[ "$web_tests_mode" == full ]]; then',
            'web" run test:e2e': 'if [[ "$web_tests_mode" == full ]]; then',
            'check-web-headers.sh "$fixture/web"': 'if [[ "$web_tests_mode" == full ]]; then',
            'mobile" run test:coverage': 'if [[ "$mobile_tests_mode" == full ]]; then',
        }
        for suite, guard in guards.items():
            with self.subTest(suite=suite):
                before = self.code[: self.code.index(suite)]
                self.assertGreater(before.rindex(guard), before.rindex("\n    if "))

    def test_mobile_subset_still_tests_its_own_privacy_manifest(self):
        self.assertIn("exec jest src/privacy-manifest.test.ts", self.code)


class FixturePortOffsetTests(unittest.TestCase):
    PORTS = (5432, 6379, 8080, 8081, 9090, 18081)

    def offsets(self) -> dict[str, int]:
        code = GATE.read_text()
        start = code.index("FIXTURE_PORT_STRIDE=")
        end = code.index("\n}\n", code.index("flavor_port_offset() {")) + 3
        flavors = re.findall(r"^\s+([a-z|-]+)\) flags=", code, re.M)
        names = [name for label in flavors for name in label.split("|")]
        script = code[start:end] + "".join(
            f'echo "{name} $(flavor_port_offset {name})"\n' for name in names
        )
        result = run_process(["bash", "-c", script], capture_output=True, text=True, check=True)
        pairs = (line.split() for line in result.stdout.splitlines())
        return {name: int(offset) for name, offset in pairs}

    def test_every_flavor_publishes_host_ports_no_other_flavor_uses(self):
        offsets = self.offsets()
        self.assertIn("platform", offsets)
        self.assertIn("platform-standalone", offsets)
        taken: dict[int, str] = {}
        for flavor, offset in offsets.items():
            self.assertGreater(offset, 0, flavor)
            for port in self.PORTS:
                shifted = port + offset
                self.assertNotIn(shifted, self.PORTS, flavor)
                self.assertNotIn(shifted, taken, f"{flavor} and {taken.get(shifted)}")
                taken[shifted] = flavor


class FixtureBackendTestRunTests(unittest.TestCase):
    """Backend tests run once under nextest against one PostgreSQL server per lane."""

    def setUp(self):
        self.code = GATE.read_text()
        start = self.code.index("fixture_backend_tests() {")
        self.body = self.code[start : self.code.index("\n}\n", start)]

    def test_nextest_runs_every_target_and_every_ignored_test(self):
        self.assertIn("fixture_cargo nextest run", self.body)
        self.assertIn("--workspace", self.body)
        self.assertIn("--all-targets --run-ignored all", self.body)
        self.assertIn("--workspace --doc", self.body)
        self.assertNotIn("--include-ignored", self.code)
        self.assertNotIn("--test openapi_drift", self.code)

    def test_the_server_is_named_per_lane(self):
        start = self.code.index("ensure_shared_postgres() {")
        self.assertIn(
            '"baukit-fixture-postgres-${BAUKIT_FIXTURE_BUILD_NAME:-flavors}-$$-',
            self.code[start : self.code.index("\n}\n", start)],
        )

    def test_the_server_starts_in_the_gate_shell_before_the_branches(self):
        loop = self.code[self.code.index('for flavor in "${flavors[@]}"; do') :]
        self.assertLess(
            loop.index("        ensure_shared_postgres\n"),
            loop.index("start_fixture_branch backend"),
        )
        self.assertNotIn("ensure_shared_postgres", self.body)

    def test_pyyaml_is_installed_before_the_backend_branch_that_imports_it(self):
        loop = self.code[self.code.index('for flavor in "${flavors[@]}"; do') :]
        self.assertLess(
            loop.index("scripts/install-deploy-tools.sh --only pyyaml"),
            loop.index("start_fixture_branch backend"),
        )
        for check in ("check-gitops-fixture", "check-deploy-values", "check-deploy-config"):
            with self.subTest(check=check):
                self.assertIn(f"    with_pyyaml python3 scripts/{check}.py", self.code)

    def test_tool_drift_runs_once(self):
        self.assertIn('-E "not binary_id($name-mcp::tool_drift)"', self.body)
        self.assertEqual(self.code.count("--test tool_drift"), 1)


class FixtureMcpRemoteTests(unittest.TestCase):
    """The auth flavor carries the remote MCP smoke that used to run in its own lane."""

    def test_auth_generates_a_worker_and_shares_one_stack_with_mcp_smoke(self):
        code = GATE.read_text()
        self.assertIn("auth) flags=(--backend --mobile --web --worker --auth oidc --mcp);", code)
        web_stack = code.index(
            'python3 scripts/web-session-stack.py "$fixture" --keep-stack-info "$shared_stack_info"'
        )
        smoke = code.index(
            'python3 scripts/mcp-remote-smoke.py "$fixture" --reuse-stack "$shared_stack_info"'
        )
        teardown = code.index("        teardown_shared_stack\n", smoke)
        self.assertLess(code.index('-p "$name-bin" --bins'), web_stack)
        self.assertLess(web_stack, smoke)
        self.assertLess(smoke, teardown)


class FixtureBranchOrderTests(unittest.TestCase):
    """Backend, web and mobile checks overlap; steps that need several branches follow them."""

    def setUp(self):
        self.code = GATE.read_text()
        self.loop = self.code[self.code.index('for flavor in "${flavors[@]}"; do') :]

    def function_body(self, name):
        start = self.code.index(f"{name}() {{")
        return self.code[start : self.code.index("\n}\n", start)]

    def test_branches_start_after_the_repo_lint_loop_and_end_before_the_shared_steps(self):
        lint = self.loop.index("scripts/repo-lint.sh")
        wait = self.loop.index("    wait_fixture_branches\n")
        for branch in ("backend backend_checks", "web web_checks", "mobile mobile_checks"):
            with self.subTest(branch=branch):
                self.assertLess(lint, self.loop.index(f"start_fixture_branch {branch}"))
                self.assertLess(self.loop.index(f"start_fixture_branch {branch}"), wait)
        for shared in ("exec baukit-lint-audit", "web-session-stack.py", "mcp-remote-smoke.py"):
            with self.subTest(step=shared):
                self.assertLess(wait, self.loop.index(shared))

    def test_the_format_check_runs_before_the_branches_and_again_after_them(self):
        check = 'check_fixture_format "$fixture" "$format_client"\n'
        first = self.loop.index(check)
        self.assertLess(
            self.loop.index('install_fixture_node_modules "$fixture/$format_client"'), first
        )
        self.assertLess(first, self.loop.index("start_fixture_branch"))
        self.assertLess(
            self.loop.index("    wait_fixture_branches\n"), self.loop.index(check, first + 1)
        )

    def test_each_check_runs_in_its_own_branch(self):
        expected = {
            "backend_checks": ("fixture_backend_tests", "trace-e2e.sh run", "--test tool_drift"),
            "web_checks": ('web" run test:coverage', 'web" run check:bundle', "test:e2e"),
            "mobile_checks": (
                'mobile" run test:coverage',
                'mobile" run check:bundle',
                "expo export",
            ),
        }
        for function, checks in expected.items():
            body = self.function_body(function)
            for check in checks:
                with self.subTest(function=function, check=check):
                    self.assertIn(check, body)

    def test_one_flavor_starts_its_backend_image_beside_its_other_branches(self):
        smoke = 'sh "$fixture/scripts/backend-image-smoke.sh" "$shared_postgres_container"'
        self.assertEqual(self.code.count(smoke), 1)
        body = self.function_body("image_checks")
        self.assertIn(smoke, body)
        profile = (
            'if [[ "$flavor" == auth ]]; then'
            ' python3 scripts/backend-profile-smoke.py "$fixture"; fi'
        )
        self.assertLess(body.index(smoke), body.index(profile))
        start = self.loop.index("start_fixture_branch image image_checks")
        self.assertIn(
            'if [[ "$flavor" == auth && "$skip_image" != 1 ]]; then',
            self.loop[:start].splitlines()[-2],
        )
        self.assertLess(self.loop.rindex("        ensure_shared_postgres\n", 0, start), start)
        self.assertLess(start, self.loop.index("    wait_fixture_branches\n"))

    def test_only_image_and_skip_image_modes_are_mutually_exclusive(self):
        result = run_process(
            ["bash", str(GATE)],
            env={
                **os.environ,
                "BAUKIT_FIXTURE_ONLY_IMAGE": "1",
                "BAUKIT_FIXTURE_SKIP_IMAGE": "1",
            },
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("cannot both be 1", result.stderr)

    def test_branches_split_the_grant(self):
        self.assertIn('--test-threads "$backend_workers"', self.code)
        backend = self.function_body("backend_checks")
        self.assertIn("export CARGO_BUILD_JOBS=$backend_workers", backend)
        self.assertIn(
            "export VITEST_MAX_WORKERS=$client_workers E2E_WORKERS=$client_workers",
            self.function_body("web_checks"),
        )
        mobile = self.function_body("mobile_checks")
        self.assertIn('--maxWorkers="$client_workers"', mobile)
        self.assertIn('--max-workers "$client_workers"', mobile)

    def split(self, grant, *branches):
        flags = " ".join(
            f"{name}={str(name in branches).lower()}" for name in ("backend", "web", "mobile")
        )
        script = (
            f"{self.function_body('split_fixture_workers')}\n}}\n"
            f"fixture_workers={grant} {flags}; split_fixture_workers\n"
            'echo "$backend_workers $client_workers"'
        )
        result = run_process(["bash", "-c", script], check=True, capture_output=True, text=True)
        return tuple(int(value) for value in result.stdout.split())

    def test_the_backend_takes_half_and_the_clients_share_the_rest(self):
        self.assertEqual(self.split(6, "backend", "web", "mobile"), (3, 2))
        self.assertEqual(self.split(6, "backend", "web"), (3, 3))
        self.assertEqual(self.split(6, "backend"), (6, 1))
        self.assertEqual(self.split(6, "web", "mobile")[1], 3)
        self.assertEqual(self.split(2, "backend", "web", "mobile"), (1, 1))


class FixtureFormatTests(unittest.TestCase):
    """Runs check_fixture_format on a product with a stand-in for pnpm."""

    def check(self, status):
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, directory)
        (directory / "web").mkdir()
        (directory / "web" / "page.tsx").write_text("page\n")
        script = f"""
            set -euo pipefail
            . {BRANCHES}
            corepack() {{ echo "corepack $*"; git -C {directory} ls-files; return {status}; }}
            check_fixture_format {directory} web
            echo branches-start
        """
        result = run_process(["bash", "-c", script], capture_output=True, text=True)
        self.assertFalse((directory / ".git").exists())
        self.assertIn(f"corepack pnpm --dir {directory}/web exec baukit-format", result.stdout)
        self.assertIn("web/page.tsx", result.stdout)
        return result

    def test_an_unformatted_file_stops_the_flavor_before_its_branches(self):
        result = self.check(1)
        self.assertEqual(result.returncode, 1)
        self.assertNotIn("branches-start", result.stdout)

    def test_a_formatted_product_goes_on(self):
        result = self.check(0)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("branches-start", result.stdout)


class FixtureBranchRunTests(unittest.TestCase):
    """Runs fixture-branches.sh with stand-in branches."""

    def setUp(self):
        self.directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.directory)

    def script(self, body):
        return f"set -euo pipefail\n. {BRANCHES}\ndir={self.directory}\n{body}"

    def run_branches(self, body):
        return run_process(
            ["bash", "-c", self.script(body)],
            capture_output=True,
            text=True,
            timeout=60,
        )

    def test_a_failing_branch_fails_the_run_and_names_the_branch_and_command(self):
        result = self.run_branches(
            """
            broken() { echo building; false the-failing-check; echo unreachable; }
            slow() { sleep 1; touch "$dir/slow-finished"; }
            start_fixture_branch web broken "$dir"
            start_fixture_branch mobile slow "$dir"
            wait_fixture_branches
            echo after-the-branches
            """
        )
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0, output)
        self.assertIn("[web] building", output)
        self.assertIn("[web] fixture branch web: exit 1 from `false the-failing-check`", output)
        self.assertIn("[web] fixture branch web:   in broken, called at", output)
        self.assertIn("fixture branches failed: web", output)
        self.assertIn("Fixture branch mobile ended after", output)
        self.assertNotIn("unreachable", output)
        self.assertNotIn("after-the-branches", output)
        self.assertIn("[web] building", (self.directory / "web.log").read_text())

    def test_a_failing_branch_does_not_leave_the_others_running(self):
        result = self.run_branches(
            """
            broken() { false; }
            slow() { sleep 1; touch "$dir/slow-finished"; }
            start_fixture_branch backend broken "$dir"
            start_fixture_branch web slow "$dir"
            wait_fixture_branches || { ls "$dir" >"$dir/seen-on-return"; exit 1; }
            """
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("slow-finished", (self.directory / "seen-on-return").read_text())

    def test_passing_branches_pass_the_run(self):
        result = self.run_branches(
            """
            one() { echo one; }
            two() { echo two; }
            start_fixture_branch backend one "$dir"
            start_fixture_branch mobile two "$dir"
            wait_fixture_branches
            echo after-the-branches
            """
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("[backend] one", result.stdout)
        self.assertIn("[mobile] two", result.stdout)
        self.assertIn("after-the-branches", result.stdout)

    def test_term_stops_every_branch_before_the_exit_cleanup(self):
        sleeper = "sleep 30.4242"
        branches = ("backend", "web")
        process = start_process(
            [
                "bash",
                "-c",
                self.script(
                    f"""
                    trap 'stop_fixture_branches; ps -eo args >"$dir/at-cleanup"' EXIT
                    trap 'exit 143' TERM
                    long() {{ touch "$dir/started"; {sleeper}; }}
                    for branch in {" ".join(branches)}; do
                        start_fixture_branch "$branch" long "$dir"
                    done
                    wait_fixture_branches
                    """
                ),
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.addCleanup(self.kill_leftovers, sleeper)
        deadline = time.monotonic() + 20
        while self.running(sleeper) < len(branches) and time.monotonic() < deadline:
            time.sleep(0.05)
        self.assertEqual(self.running(sleeper), len(branches))
        process.send_signal(signal.SIGTERM)
        self.assertEqual(process.wait(timeout=20), 143)
        at_cleanup = (self.directory / "at-cleanup").read_text().splitlines()
        self.assertNotIn(sleeper, [line.strip() for line in at_cleanup])
        self.assertEqual(self.running(sleeper), 0)

    def test_a_stopped_branch_can_still_print_while_it_cleans_up(self):
        process = start_process(
            [
                "bash",
                "-c",
                self.script(
                    """
                    trap stop_fixture_branches EXIT
                    trap 'exit 143' TERM
                    cleaning() {
                        trap 'sleep 0.5; echo removing; echo removed; touch "$dir/clean"; exit' TERM
                        touch "$dir/started"
                        while :; do sleep 0.1; done
                    }
                    start_fixture_branch image cleaning "$dir"
                    wait_fixture_branches
                    """
                ),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        deadline = time.monotonic() + 20
        while not (self.directory / "started").exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        process.send_signal(signal.SIGTERM)
        output, _ = process.communicate(timeout=20)
        self.assertEqual(process.returncode, 143)
        self.assertIn("[image] removed", output)
        self.assertTrue((self.directory / "clean").exists())

    @staticmethod
    def pids_running(command):
        pids = []
        for entry in Path("/proc").iterdir():
            if not entry.name.isdigit():
                continue
            try:
                arguments = (entry / "cmdline").read_bytes().split(b"\0")
            except OSError:
                continue
            if b" ".join(part for part in arguments if part).decode(errors="replace") == command:
                pids.append(int(entry.name))
        return pids

    def running(self, command):
        return len(self.pids_running(command))

    def kill_leftovers(self, command):
        for pid in self.pids_running(command):
            os.kill(pid, signal.SIGKILL)


class FixtureDiffPlannerTests(unittest.TestCase):
    """Verifies structural file diffing selects every affected test without silent skips."""

    def setUp(self):
        self.directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.directory)
        code = GATE.read_text()
        start = code.index("plan_fixture_diff_tests() {")
        self.planner_fn = code[start : code.index("\n}\n", start) + 3]

    def write(self, root: Path, files: dict[str, str]) -> None:
        for rel, body in files.items():
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(body, encoding="utf-8")

    def plan(
        self, cur: Path, ref: Path, *, app: str = "fixture", mcp: bool = False
    ) -> dict[str, str]:
        plan_file = self.directory / "plan.sh"
        script = (
            f"set -euo pipefail\n{self.planner_fn}\n"
            f'plan_fixture_diff_tests "{cur}" "{ref}" "{app}" "{str(mcp).lower()}" "{plan_file}"\n'
            f'. "{plan_file}"\n'
            'printf "backend_mode=%s\\n" "$diff_backend_mode"\n'
            'printf "backend_filter=%s\\n" "$diff_backend_filter"\n'
            'printf "web_mode=%s\\n" "$diff_web_mode"\n'
            'printf "web_tests=%s\\n" "${diff_web_tests[*]}"\n'
            'printf "web_headers=%s\\n" "$diff_web_headers"\n'
            'printf "web_e2e=%s\\n" "$diff_web_e2e"\n'
            'printf "web_screenshots=%s\\n" "$diff_web_screenshots"\n'
            'printf "mobile_mode=%s\\n" "$diff_mobile_mode"\n'
            'printf "mobile_tests=%s\\n" "${diff_mobile_tests[*]}"\n'
        )
        result = run_process(["bash", "-c", script], check=True, capture_output=True, text=True)
        return dict(line.split("=", 1) for line in result.stdout.splitlines())

    def test_identical_trees_skip_all_client_suites(self):
        base = {
            "backend/crates/app-bin/src/lib.rs": "pub fn ok() {}\n",
            "web/src/auth.ts": "export const x = 1;\n",
            "web/src/auth.test.ts": "import './auth';\n",
            "mobile/src/privacy-manifest.test.ts": "test('ok', () => {});\n",
        }
        cur, ref = self.directory / "cur", self.directory / "ref"
        self.write(cur, base)
        self.write(ref, base)
        planned = self.plan(cur, ref)
        self.assertEqual(planned["backend_mode"], "skip")
        self.assertEqual(planned["web_mode"], "skip")
        self.assertEqual(planned["mobile_mode"], "skip")

    def test_changed_files_select_targeted_filters_and_importers(self):
        ref_files = {
            "backend/openapi.json": '{"version":"1"}\n',
            "backend/Dockerfile": "FROM scratch\n",
            "backend/tests/provider_config.rs": "fn t() {}\n",
            "web/src/auth.ts": "export const provider = 'oidc';\n",
            "web/src/auth.test.ts": "import './auth';\n",
            "web/src/unrelated.test.ts": "export {};\n",
            "web/nginx/runtime-values.conf": "oidc\n",
            "web/e2e/tests/qa.spec.ts": "test();\n",
            "web/e2e/screenshots/home.spec.ts": "shot();\n",
            "mobile/src/auth.ts": "export const provider = 'oidc';\n",
            "mobile/src/auth.test.ts": "import './auth';\n",
            "mobile/src/privacy-manifest.test.ts": "test();\n",
        }
        cur_files = {
            **ref_files,
            "backend/openapi.json": '{"version":"2"}\n',
            "backend/Dockerfile": "FROM alpine\n",
            "backend/tests/purge_process.rs": "fn p() {}\n",
            "web/src/auth.ts": "export const provider = 'clerk';\n",
            "web/nginx/runtime-values.conf": "clerk\n",
            "mobile/src/auth.ts": "export const provider = 'clerk';\n",
        }
        cur, ref = self.directory / "cur", self.directory / "ref"
        self.write(cur, cur_files)
        self.write(ref, ref_files)
        planned = self.plan(cur, ref, app="app", mcp=True)
        self.assertEqual(planned["backend_mode"], "targeted")
        self.assertIn("test(/^openapi_drift::/)", planned["backend_filter"])
        self.assertIn("test(/^purge_process::/)", planned["backend_filter"])
        self.assertIn("not binary_id(app-mcp::tool_drift)", planned["backend_filter"])
        self.assertEqual(planned["web_mode"], "targeted")
        self.assertEqual(planned["web_tests"], "src/auth.test.ts")
        self.assertEqual(planned["web_headers"], "true")
        self.assertEqual(planned["web_e2e"], "false")
        self.assertEqual(planned["web_screenshots"], "false")
        self.assertEqual(planned["mobile_mode"], "targeted")
        self.assertEqual(planned["mobile_tests"], "src/auth.test.ts src/privacy-manifest.test.ts")

    def test_unmatched_mobile_src_change_falls_back_to_full_despite_privacy_manifest(self):
        ref_files = {
            "mobile/src/widget.ts": "export const x = 1;\n",
            "mobile/src/other.test.ts": "export {};\n",
            "mobile/src/privacy-manifest.test.ts": "test('privacy', () => {});\n",
        }
        cur_files = {**ref_files, "mobile/src/widget.ts": "export const x = 2;\n"}
        cur, ref = self.directory / "cur", self.directory / "ref"
        self.write(cur, cur_files)
        self.write(ref, ref_files)
        planned = self.plan(cur, ref)
        self.assertEqual(planned["mobile_mode"], "full")

    def test_mixed_mapped_and_unmapped_changes_fall_back_to_full(self):
        ref_files = {
            "backend/openapi.json": '{"version":"1"}\n',
            "backend/crates/app-bin/src/routes.rs": "pub fn r() {}\n",
            "web/src/auth.ts": "export const provider = 'oidc';\n",
            "web/src/auth.test.ts": "import './auth';\n",
            "web/src/unmatched.ts": "export const y = 1;\n",
            "mobile/src/auth.ts": "export const provider = 'oidc';\n",
            "mobile/src/auth.test.ts": "import './auth';\n",
            "mobile/src/unmatched.ts": "export const y = 1;\n",
            "mobile/src/privacy-manifest.test.ts": "test('privacy', () => {});\n",
        }
        cur_files = {
            **ref_files,
            "backend/openapi.json": '{"version":"2"}\n',
            "backend/crates/app-bin/src/routes.rs": "pub fn r() { let _ = 1; }\n",
            "web/src/auth.ts": "export const provider = 'clerk';\n",
            "web/src/unmatched.ts": "export const y = 2;\n",
            "mobile/src/auth.ts": "export const provider = 'clerk';\n",
            "mobile/src/unmatched.ts": "export const y = 2;\n",
        }
        cur, ref = self.directory / "cur", self.directory / "ref"
        self.write(cur, cur_files)
        self.write(ref, ref_files)
        planned = self.plan(cur, ref)
        self.assertEqual(planned["backend_mode"], "full")
        self.assertEqual(planned["web_mode"], "full")
        self.assertEqual(planned["mobile_mode"], "full")

    def test_backend_cargo_toml_or_test_support_with_openapi_falls_back_to_full(self):
        base = {
            "backend/openapi.json": '{"version":"1"}\n',
            "backend/Cargo.toml": '[workspace]\nmembers = ["crates/app-bin"]\n',
            "backend/tests/support/mod.rs": "pub fn helper() {}\n",
            "backend/tests/main.rs": "mod support;\n",
        }
        for unmapped_rel in (
            "backend/Cargo.toml",
            "backend/tests/support/mod.rs",
            "backend/tests/main.rs",
        ):
            with self.subTest(unmapped=unmapped_rel):
                cur = self.directory / f"cur-{Path(unmapped_rel).name}"
                ref = self.directory / f"ref-{Path(unmapped_rel).name}"
                self.write(ref, base)
                self.write(
                    cur,
                    {
                        **base,
                        "backend/openapi.json": '{"version":"2"}\n',
                        unmapped_rel: base[unmapped_rel] + "# changed\n",
                    },
                )
                planned = self.plan(cur, ref)
                self.assertEqual(planned["backend_mode"], "full")

    def test_removed_backend_source_file_falls_back_to_full(self):
        ref_files = {
            "backend/openapi.json": '{"version":"1"}\n',
            "backend/crates/app-bin/src/old_route.rs": "pub fn old() {}\n",
        }
        cur_files = {
            "backend/openapi.json": '{"version":"1"}\n',
        }
        cur, ref = self.directory / "cur", self.directory / "ref"
        self.write(cur, cur_files)
        self.write(ref, ref_files)
        planned = self.plan(cur, ref)
        self.assertEqual(planned["backend_mode"], "full")

    def test_ts_global_config_change_falls_back_to_full(self):
        ref_files = {
            "web/package.json": '{"name":"web","version":"1.0.0"}\n',
            "web/src/auth.ts": "export const provider = 'oidc';\n",
            "web/src/auth.test.ts": "import './auth';\n",
            "mobile/package.json": '{"name":"mobile","version":"1.0.0"}\n',
            "mobile/src/auth.ts": "export const provider = 'oidc';\n",
            "mobile/src/auth.test.ts": "import './auth';\n",
            "mobile/src/privacy-manifest.test.ts": "test('privacy', () => {});\n",
        }
        cur_files = {
            **ref_files,
            "web/package.json": '{"name":"web","version":"1.0.1"}\n',
            "web/src/auth.ts": "export const provider = 'clerk';\n",
            "mobile/package.json": '{"name":"mobile","version":"1.0.1"}\n',
            "mobile/src/auth.ts": "export const provider = 'clerk';\n",
        }
        cur, ref = self.directory / "cur", self.directory / "ref"
        self.write(cur, cur_files)
        self.write(ref, ref_files)
        planned = self.plan(cur, ref)
        self.assertEqual(planned["web_mode"], "full")
        self.assertEqual(planned["mobile_mode"], "full")


class FixtureNodeModulesSeedTests(unittest.TestCase):
    """Tests reflink node_modules seeding, offline reuse, fallback, and lockfile keying."""

    def setUp(self):
        self.directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.directory)
        self.bin_dir = self.directory / "bin"
        self.bin_dir.mkdir()
        self.seed_dir = self.directory / "seeds"
        self.log = self.directory / "pnpm.log"
        corepack = self.bin_dir / "corepack"
        corepack.write_text(
            """#!/bin/sh
echo "$*" >>"$FAKE_PNPM_LOG"
dir=""
offline=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --dir) dir="$2"; shift ;;
    --offline) offline=1 ;;
  esac
  shift
done
if [ "$offline" = 1 ] && [ -f "$FAKE_OFFLINE_FAIL" ]; then
  exit 1
fi
mkdir -p "$dir/node_modules/demo"
echo "installed" >"$dir/node_modules/demo/marker.txt"
""",
            encoding="utf-8",
        )
        corepack.chmod(0o755)
        node = self.bin_dir / "node"
        node.write_text("#!/bin/sh\necho v26.15.1\n", encoding="utf-8")
        node.chmod(0o755)

    def make_client(self, name: str, lock: str = "lock-v1\n") -> Path:
        client = self.directory / name
        client.mkdir(parents=True)
        (client / "pnpm-lock.yaml").write_text(lock, encoding="utf-8")
        (client / "package.json").write_text('{"name":"demo"}\n', encoding="utf-8")
        return client

    def run_install(self, client: Path, **extra_env: str) -> list[str]:
        if self.log.exists():
            self.log.unlink()
        env = {
            **os.environ,
            "PATH": f"{self.bin_dir}{os.pathsep}{os.environ['PATH']}",
            "BAUKIT_FIXTURE_SEED_DIR": str(self.seed_dir),
            "FAKE_PNPM_LOG": str(self.log),
            "FAKE_OFFLINE_FAIL": str(self.directory / "offline-fail"),
            **extra_env,
        }
        run_process(
            [
                "bash",
                "-c",
                f'set -euo pipefail; . "{BRANCHES}"; install_fixture_node_modules "{client}"',
            ],
            env=env,
            check=True,
        )
        return self.log.read_text(encoding="utf-8").splitlines()

    def test_seeds_on_miss_reuses_offline_on_hit_and_falls_back_on_offline_failure(self):
        first = self.make_client("web-1")
        calls = self.run_install(first)
        self.assertEqual(len(calls), 1)
        self.assertNotIn("--offline", calls[0])
        self.assertTrue((first / "node_modules/demo/marker.txt").is_file())
        ready_markers = list(self.seed_dir.glob("*/.ready"))
        self.assertEqual(len(ready_markers), 1)

        second = self.make_client("web-2")
        calls = self.run_install(second)
        self.assertEqual(len(calls), 1)
        self.assertIn("--offline", calls[0])
        self.assertTrue((second / "node_modules/demo/marker.txt").is_file())

        third = self.make_client("web-3")
        (self.directory / "offline-fail").touch()
        calls = self.run_install(third)
        self.assertEqual(len(calls), 2)
        self.assertIn("--offline", calls[0])
        self.assertNotIn("--offline", calls[1])

    def test_different_lockfile_uses_a_separate_seed_and_opt_out_bypasses_seed(self):
        first = self.make_client("web-a", lock="lock-a\n")
        second = self.make_client("web-b", lock="lock-b\n")
        self.run_install(first)
        calls = self.run_install(second)
        self.assertEqual(len(calls), 1)
        self.assertNotIn("--offline", calls[0])
        self.assertEqual(len(list(self.seed_dir.glob("*/.ready"))), 2)

        bypass = self.make_client("web-c", lock="lock-a\n")
        calls = self.run_install(bypass, BAUKIT_FIXTURE_NODE_MODULES_SEED="0")
        self.assertEqual(len(calls), 1)
        self.assertNotIn("--offline", calls[0])


if __name__ == "__main__":
    unittest.main()
