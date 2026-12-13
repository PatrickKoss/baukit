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
    """Subset flavors skip only suites that combined runs on a tree the gate proves equal."""

    def setUp(self):
        self.code = GATE.read_text()

    def flavor_case(self, flavor):
        return re.search(rf"^\s+{re.escape(flavor)}\) (.*);;$", self.code, re.MULTILINE).group(1)

    def test_only_backend_web_and_mobile_leave_their_tests_to_combined(self):
        subsets = re.findall(r"^\s+([a-z|-]+)\) .*tests_in=(\S+) ;;$", self.code, re.MULTILINE)
        self.assertCountEqual(
            subsets, [("backend", "combined"), ("web", "combined"), ("mobile", "combined")]
        )
        self.assertEqual(
            self.flavor_case("combined").split("; ")[0], "flags=(--backend --mobile --web)"
        )

    def test_the_covering_tree_is_generated_with_combined_flags_and_diffed(self):
        start = self.code.index('if [[ -n "$tests_in" ]]; then')
        block = self.code[start : self.code.index("\n    fi\n", start)]
        self.assertIn('baukit new "$name" --backend --mobile --web \\\n', block)
        self.assertIn('--port-offset "$(flavor_port_offset "$flavor")" --dir "$covering"', block)
        self.assertIn(
            'diff -r -x privacy-manifest.json -x qa "$fixture/$client" "$covering/$name/$client"',
            block,
        )
        self.assertNotIn("||", block)

    def test_every_suite_is_guarded_by_tests_in(self):
        for suite in (
            "fixture_backend_tests\n",
            "run test:coverage",
            "test:e2e",
            "check-web-headers.sh",
        ):
            with self.subTest(suite=suite):
                before = self.code[: self.code.index(suite)]
                self.assertGreater(
                    before.rindex('if [[ -z "$tests_in" ]]; then'), before.rindex("\n    if ")
                )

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

    def test_the_server_is_named_per_lane_and_removed_on_exit(self):
        name = '"baukit-fixture-postgres-${BAUKIT_FIXTURE_BUILD_NAME:-flavors}-$$"'
        start = self.code.index("ensure_shared_postgres() {")
        self.assertIn(name, self.code[start : self.code.index("\n}\n", start)])
        self.assertIn("trap 'stop_fixture_branches; remove_shared_postgres' EXIT", self.code)
        self.assertIn("trap 'exit 130' INT", self.code)

    def test_the_server_starts_in_the_gate_shell_before_the_branches(self):
        loop = self.code[self.code.index('for flavor in "${flavors[@]}"; do') :]
        self.assertLess(
            loop.index("        ensure_shared_postgres\n"),
            loop.index("start_fixture_branch backend"),
        )
        self.assertNotIn("ensure_shared_postgres", self.body)

    def test_tool_drift_runs_once(self):
        self.assertIn('-E "not binary_id($name-mcp::tool_drift)"', self.body)
        self.assertEqual(self.code.count("--test tool_drift"), 1)


class FixtureMcpRemoteTests(unittest.TestCase):
    """The auth flavor carries the remote MCP smoke that used to run in its own lane."""

    def test_auth_generates_a_worker_and_runs_the_mcp_smoke(self):
        code = GATE.read_text()
        self.assertIn("auth) flags=(--backend --mobile --web --worker --auth oidc --mcp);", code)
        smoke = code.index('python3 scripts/mcp-remote-smoke.py "$fixture"')
        self.assertLess(code.index('-p "$name-bin" --bins'), smoke)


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
        for shared in ("exec baukit-format", "web-session-stack.py", "mcp-remote-smoke.py"):
            with self.subTest(step=shared):
                self.assertLess(wait, self.loop.index(shared))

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
        self.assertIn(smoke, self.function_body("image_checks"))
        start = self.loop.index("start_fixture_branch image image_checks")
        self.assertIn('if [[ "$flavor" == auth ]]; then', self.loop[:start].splitlines()[-2])
        self.assertLess(self.loop.index("        ensure_shared_postgres\n"), start)
        self.assertLess(start, self.loop.index("    wait_fixture_branches\n"))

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


if __name__ == "__main__":
    unittest.main()
