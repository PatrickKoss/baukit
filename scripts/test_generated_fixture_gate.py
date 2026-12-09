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


if __name__ == "__main__":
    unittest.main()
