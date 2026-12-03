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
    """Flavors in one run share a target dir, so only the first compiles the baukit crates."""

    def setUp(self):
        self.code = [
            line.strip()
            for line in GATE.read_text().splitlines()
            if not line.lstrip().startswith("#")
        ]
        self.loop_start = self.code.index('for flavor in "${flavors[@]}"; do')

    def test_one_target_dir_is_exported_before_the_flavor_loop(self):
        exports = [i for i, line in enumerate(self.code) if "CARGO_TARGET_DIR=" in line]
        self.assertEqual(len(exports), 1, exports)
        self.assertLess(exports[0], self.loop_start)
        self.assertEqual(
            self.code[exports[0]],
            'export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture_parent/target}"',
        )

    def test_no_backend_cargo_call_picks_its_own_target_dir(self):
        cargo_calls = [line for line in self.code[self.loop_start :] if line.startswith("cargo ")]
        self.assertTrue(cargo_calls)
        for line in cargo_calls:
            with self.subTest(line=line):
                self.assertNotIn("--target-dir", line)
                self.assertNotIn("CARGO_TARGET_DIR", line)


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


if __name__ == "__main__":
    unittest.main()
