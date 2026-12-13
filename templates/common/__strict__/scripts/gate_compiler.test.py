import importlib.util
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "gate_compiler.py"
SPEC = importlib.util.spec_from_file_location("gate_compiler", SCRIPT)
gate_compiler = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gate_compiler)


def settings(**gate):
    return {"gate": {key.replace("_", "-"): value for key, value in gate.items()}}


def installed(name):
    return f"/opt/bin/{name}"


def missing(_name):
    return None


class WrapperTests(unittest.TestCase):
    def choose(self, environment, table=None, disabled=False, which=installed):
        line = gate_compiler.choose_wrapper(environment, table or {}, disabled, which)
        return line, environment

    def test_without_the_setting_an_installed_cache_stays_off(self):
        line, environment = self.choose({})
        self.assertEqual(environment, {"RUSTC_WRAPPER": ""})
        self.assertEqual(
            line, "rustc wrapper none (gate.compiler-cache or RUSTC_WRAPPER turns one on)"
        )

    def test_the_setting_uses_an_installed_kache_without_incremental_compilation(self):
        environment = {"XDG_CACHE_HOME": "/xdg", "CARGO_INCREMENTAL": "1"}
        line, environment = self.choose(environment, settings(compiler_cache=True))
        self.assertEqual(environment["RUSTC_WRAPPER"], "/opt/bin/kache")
        self.assertEqual(environment["CARGO_INCREMENTAL"], "0")
        self.assertEqual(line, "rustc wrapper /opt/bin/kache, cache dir /xdg/kache")

    def test_the_setting_without_kache_builds_without_a_cache_and_says_so(self):
        line, environment = self.choose({}, settings(compiler_cache=True), which=missing)
        self.assertEqual(environment, {"RUSTC_WRAPPER": ""})
        self.assertEqual(
            line, "rustc wrapper none (gate.compiler-cache is on, kache is not installed)"
        )

    def test_a_wrapper_in_the_environment_wins_over_the_setting(self):
        for wrapper in ("sccache", ""):
            with self.subTest(wrapper=wrapper):
                line, environment = self.choose(
                    {"RUSTC_WRAPPER": wrapper, "SCCACHE_DIR": "/cache/sc"},
                    settings(compiler_cache=True),
                )
                self.assertEqual(environment["RUSTC_WRAPPER"], wrapper)
                self.assertIn(f"rustc wrapper {wrapper or 'none'}", line)

    def test_the_flag_wins_over_the_setting_and_the_environment(self):
        line, environment = self.choose(
            {"RUSTC_WRAPPER": "kache"}, settings(compiler_cache=True), disabled=True
        )
        self.assertEqual(environment, {"RUSTC_WRAPPER": ""})
        self.assertEqual(line, "rustc wrapper none (--no-compiler-cache)")

    def test_an_unknown_wrapper_prints_only_its_name(self):
        line, _ = self.choose({"RUSTC_WRAPPER": "ccwrap"})
        self.assertEqual(line, "rustc wrapper ccwrap")

    def test_the_identity_names_the_wrapper_and_its_version_but_not_its_path(self):
        with tempfile.TemporaryDirectory() as directory:
            wrapper = Path(directory) / "kache"
            wrapper.write_text("#!/bin/sh\necho 1.2.3\n")
            wrapper.chmod(0o755)
            self.assertEqual(
                gate_compiler.wrapper_identity({"RUSTC_WRAPPER": str(wrapper)}), "kache 1.2.3"
            )
        self.assertEqual(gate_compiler.wrapper_identity({"RUSTC_WRAPPER": ""}), "none")


class NextestThreadTests(unittest.TestCase):
    def test_the_default_is_eight_and_a_setting_replaces_it(self):
        self.assertEqual(gate_compiler.nextest_threads({}, 64_000, 1024), 8)
        self.assertEqual(
            gate_compiler.nextest_threads(settings(nextest_threads=20), 64_000, 1024), 20
        )

    def test_the_memory_of_the_host_still_caps_the_threads(self):
        self.assertEqual(gate_compiler.nextest_threads({}, 4096, 1024), 4)
        self.assertEqual(gate_compiler.nextest_threads({}, 512, 1024), 1)
        self.assertEqual(gate_compiler.nextest_threads({}, None, 1024), 8)


class SettingsTests(unittest.TestCase):
    def test_both_keys_reject_other_types(self):
        self.assertIsNone(gate_compiler.compiler_settings_error({}))
        self.assertIsNone(
            gate_compiler.compiler_settings_error(settings(compiler_cache=True, nextest_threads=4))
        )
        self.assertIn(
            "gate.compiler-cache must be true or false",
            gate_compiler.compiler_settings_error(settings(compiler_cache="kache")),
        )
        for threads in (0, -1, "8", True):
            with self.subTest(threads=threads):
                self.assertIn(
                    "gate.nextest-threads must be a positive integer",
                    gate_compiler.compiler_settings_error(settings(nextest_threads=threads)),
                )


if __name__ == "__main__":
    unittest.main()
