import importlib.util
import os
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "gate_compiler.py"
SPEC = importlib.util.spec_from_file_location("gate_compiler", SCRIPT)
gate_compiler = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gate_compiler)


def settings(**gate):
    return {"gate": {key.replace("_", "-"): value for key, value in gate.items()}}


def installed(*names):
    available = set(names)

    def lookup(name):
        return f"/opt/bin/{name}" if name in available else None

    return lookup


def missing(_name):
    return None


class WrapperTests(unittest.TestCase):
    def choose(
        self,
        environment,
        table=None,
        disabled=False,
        which=None,
        basedir=Path("/worktrees/repo"),
    ):
        lookup = which if which is not None else installed("sccache", "kache")
        line = gate_compiler.choose_wrapper(environment, table or {}, disabled, lookup, basedir)
        return line, environment

    def test_sccache_is_selected_automatically_when_installed(self):
        environment = {"XDG_CACHE_HOME": "/xdg", "CARGO_INCREMENTAL": "1"}
        line, environment = self.choose(environment)
        self.assertEqual(environment["RUSTC_WRAPPER"], "/opt/bin/sccache")
        self.assertEqual(environment["CARGO_INCREMENTAL"], "0")
        self.assertEqual(environment["SCCACHE_BASEDIRS"], "/worktrees/repo")
        self.assertEqual(line, "rustc wrapper /opt/bin/sccache, cache dir /xdg/sccache")

    def test_sccache_defaults_basedirs_to_checkout_root(self):
        environment = {}
        gate_compiler.choose_wrapper(environment, {}, False, installed("sccache"))
        self.assertEqual(environment["SCCACHE_BASEDIRS"], str(Path.cwd().resolve()))

    def test_sccache_preserves_caller_basedirs(self):
        environment = {"SCCACHE_BASEDIRS": "/custom/root"}
        _, environment = self.choose(environment)
        self.assertEqual(environment["RUSTC_WRAPPER"], "/opt/bin/sccache")
        self.assertEqual(environment["SCCACHE_BASEDIRS"], "/custom/root")

    def test_without_the_setting_kache_stays_off_when_sccache_is_absent(self):
        line, environment = self.choose({}, which=installed("kache"))
        self.assertEqual(environment, {"RUSTC_WRAPPER": ""})
        self.assertEqual(
            line,
            "rustc wrapper none (install sccache, set gate.compiler-cache, or set RUSTC_WRAPPER)",
        )

    def test_the_setting_prefers_sccache_over_kache_when_both_are_installed(self):
        environment = {"XDG_CACHE_HOME": "/xdg", "CARGO_INCREMENTAL": "1"}
        line, environment = self.choose(environment, settings(compiler_cache=True))
        self.assertEqual(environment["RUSTC_WRAPPER"], "/opt/bin/sccache")
        self.assertEqual(environment["CARGO_INCREMENTAL"], "0")
        self.assertEqual(environment["SCCACHE_BASEDIRS"], "/worktrees/repo")
        self.assertEqual(line, "rustc wrapper /opt/bin/sccache, cache dir /xdg/sccache")

    def test_the_setting_falls_back_to_kache_without_incremental_compilation(self):
        environment = {"XDG_CACHE_HOME": "/xdg", "CARGO_INCREMENTAL": "1"}
        line, environment = self.choose(
            environment, settings(compiler_cache=True), which=installed("kache")
        )
        self.assertEqual(environment["RUSTC_WRAPPER"], "/opt/bin/kache")
        self.assertEqual(environment["CARGO_INCREMENTAL"], "0")
        self.assertNotIn("SCCACHE_BASEDIRS", environment)
        self.assertEqual(line, "rustc wrapper /opt/bin/kache, cache dir /xdg/kache")

    def test_the_setting_without_either_cache_builds_without_a_wrapper_and_says_so(self):
        line, environment = self.choose({}, settings(compiler_cache=True), which=missing)
        self.assertEqual(environment, {"RUSTC_WRAPPER": ""})
        self.assertEqual(
            line,
            "rustc wrapper none (gate.compiler-cache is on, neither sccache nor kache is installed)",
        )

    def test_a_wrapper_in_the_environment_wins_over_auto_detection_and_the_setting(self):
        for wrapper in ("sccache", "kache", ""):
            with self.subTest(wrapper=wrapper):
                line, environment = self.choose(
                    {"RUSTC_WRAPPER": wrapper, "SCCACHE_DIR": "/cache/sc"},
                    settings(compiler_cache=True),
                )
                self.assertEqual(environment["RUSTC_WRAPPER"], wrapper)
                self.assertIn(f"rustc wrapper {wrapper or 'none'}", line)
                if wrapper == "":
                    self.assertNotIn("CARGO_INCREMENTAL", environment)
                    self.assertNotIn("SCCACHE_BASEDIRS", environment)

    def test_explicit_sccache_in_env_disables_incremental_and_sets_basedirs(self):
        line, environment = self.choose(
            {"RUSTC_WRAPPER": "/custom/sccache", "SCCACHE_DIR": "/cache/sc"}
        )
        self.assertEqual(environment["RUSTC_WRAPPER"], "/custom/sccache")
        self.assertEqual(environment["CARGO_INCREMENTAL"], "0")
        self.assertEqual(environment["SCCACHE_BASEDIRS"], "/worktrees/repo")
        self.assertEqual(line, "rustc wrapper /custom/sccache, cache dir /cache/sc")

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


FAKE_SCCACHE = """#!/bin/sh
echo "${TMPDIR-unset} $1" >> "$CALLS"
[ -z "$SERVER_ERROR" ] || { echo "$SERVER_ERROR" >&2; exit 2; }
"""
TEMP_DIR_ERROR = "sccache: error: Failed to create temp dir"


class SccacheServerTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.calls = self.root / "calls"

    def error(self, wrapper="sccache", server_error="", programs=("sccache", "kache", "rustc")):
        for name in programs:
            (self.root / name).write_text(FAKE_SCCACHE)
            (self.root / name).chmod(0o755)
        environment = {
            "PATH": f"{self.root}{os.pathsep}/usr/bin{os.pathsep}/bin",
            "RUSTC_WRAPPER": str(self.root / wrapper) if wrapper else "",
            "TMPDIR": str(self.root / "private"),
            "CALLS": str(self.calls),
            "SERVER_ERROR": server_error,
        }
        return gate_compiler.sccache_server_error(
            environment, lambda name: installed_at(self.root, name)
        )

    def test_the_first_compile_starts_the_server_without_the_private_tmpdir(self):
        self.assertIsNone(self.error())
        self.assertTrue(self.calls.read_text().startswith(f"unset {self.root / 'rustc'}"))

    def test_a_server_whose_folder_is_gone_is_named_with_the_way_out(self):
        error = self.error(server_error=TEMP_DIR_ERROR)
        self.assertIn("TMPDIR", error)
        self.assertIn("sccache --stop-server", error)
        self.assertIn("--no-compiler-cache", error)

    def test_another_compile_error_is_left_to_the_steps(self):
        self.assertIsNone(self.error(server_error="error: no default toolchain configured"))

    def test_nothing_runs_without_sccache_or_without_rust(self):
        self.assertIsNone(self.error(wrapper="kache"))
        self.assertIsNone(self.error(wrapper=""))
        (self.root / "rustc").unlink()
        self.assertIsNone(self.error(programs=("sccache",)))
        self.assertFalse(self.calls.exists())


def installed_at(root, name):
    return str(root / name) if (root / name).exists() else None


if __name__ == "__main__":
    unittest.main()
