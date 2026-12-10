from __future__ import annotations

import re
import unittest
from pathlib import Path

GATE = Path(__file__).resolve().parents[1] / "scripts" / "generated-fixture-gate.sh"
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
        loop = self.code[self.loop_start :]
        self.assertFalse([line for line in loop if line.startswith("cargo ")])
        cargo_calls = [line for line in loop if line.startswith("fixture_cargo ")]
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
        self.assertIn('baukit new "$name" --backend --mobile --web --dir "$covering"', block)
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
        self.assertIn(name, self.body)
        self.assertIn("trap remove_shared_postgres EXIT", self.code)
        self.assertIn("trap 'exit 130' INT", self.code)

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


if __name__ == "__main__":
    unittest.main()
