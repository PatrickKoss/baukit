import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import threading
import tomllib
import unittest
import unittest.mock
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))


def load(name):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


results = load("gate_results")
gate = load("gate")

AFFECTED = {
    "docs/**": [],
    "backend/**": ["backend"],
    "web/**": ["web", "playwright:@smoke"],
}
SHARED = ["Cargo.lock"]
INPUTS = gate.input_map({"quality": {"affected": AFFECTED, "shared": SHARED}})
STEPS = [
    results.StepSpec("rust-tests", "selected", frozenset({"rust-tests", "backend"})),
    results.StepSpec("playwright", "selected", frozenset({"playwright", "web"})),
    results.StepSpec("lint", "always", frozenset({"lint", "fast"})),
]
DAY = results.SECONDS_PER_DAY


def git_in(root):
    def git(*arguments):
        result = subprocess.run(
            ["git", "-C", str(root), *arguments], capture_output=True, text=True, check=False
        )
        return result.stdout.strip() if result.returncode == 0 else None

    return git


class Repository:
    def __init__(self, root):
        self.root = root
        self.git = git_in(root)
        root.mkdir(parents=True, exist_ok=True)
        for arguments in (
            ["init", "-q"],
            ["config", "user.email", "gate@example.invalid"],
            ["config", "user.name", "gate"],
        ):
            self.git(*arguments)
        self.write("settings.toml", "")
        for path in ("docs/a.md", "backend/lib.rs", "web/app.ts", "Cargo.lock", "README"):
            self.write(path, path)
        self.commit()

    def write(self, path, text):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-qm", "change")

    def request(
        self, settings=None, environment=None, no_cache=False, prober=None, emulator_steps=()
    ):
        machinery = results.Machinery(self.root / "settings.toml", ())
        environment = {"XDG_CACHE_HOME": str(self.root / "cache"), **(environment or {})}
        return results.CacheRequest(
            STEPS,
            settings or {},
            INPUTS,
            machinery,
            environment,
            no_cache,
            prober or (lambda command: f"0:{command} 1.0"),
            frozenset(emulator_steps),
        )

    def open(self, clock=None, **request):
        cache, line = results.open_cache(
            self.request(**request), self.git, clock or (lambda: 1000.0)
        )
        return cache, line

    def keys(self, **request):
        cache, line = self.open(**request)
        self_check = cache is not None
        assert self_check, line
        return cache.keys


class KeyTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.repository = Repository(Path(self.directory.name))

    def tearDown(self):
        self.directory.cleanup()

    def changed_keys(self, path, text="changed"):
        before = self.repository.keys()
        self.repository.write(path, text)
        self.repository.commit()
        after = self.repository.keys()
        return {name for name in before if before[name] != after[name]}

    def test_installing_a_browser_keeps_every_key(self):
        with tempfile.TemporaryDirectory() as home:

            def list_directories(command):
                if "ls " not in command:
                    return "0:1.0"
                environment = {"HOME": home, "PATH": os.environ["PATH"]}
                listing = subprocess.run(
                    ["sh", "-c", command],
                    capture_output=True,
                    text=True,
                    env=environment,
                    check=False,
                )
                return f"{listing.returncode}:{listing.stdout}"

            before = self.repository.keys(prober=list_directories)
            (Path(home) / ".cache/ms-playwright/chromium-1").mkdir(parents=True)
            self.assertEqual(before, self.repository.keys(prober=list_directories))

    def test_keys_are_stable(self):
        self.assertEqual(self.repository.keys(), self.repository.keys())

    def test_a_file_selected_by_a_token_changes_only_its_steps(self):
        self.assertEqual(self.changed_keys("backend/lib.rs"), {"rust-tests", "lint"})

    def test_a_tagged_token_counts_as_its_base_token(self):
        self.assertEqual(self.changed_keys("web/app.ts"), {"playwright", "lint"})

    def test_a_shared_file_changes_every_key(self):
        self.assertEqual(self.changed_keys("Cargo.lock"), {"rust-tests", "playwright", "lint"})

    def test_a_file_matching_no_glob_changes_every_key(self):
        self.assertEqual(self.changed_keys("README"), {"rust-tests", "playwright", "lint"})

    def test_a_new_unmatched_file_changes_every_key(self):
        self.assertEqual(self.changed_keys("new.txt"), {"rust-tests", "playwright", "lint"})

    def test_an_unrelated_file_changes_only_the_always_steps(self):
        self.assertEqual(self.changed_keys("docs/a.md"), {"lint"})

    def test_the_machinery_changes_every_key(self):
        self.assertEqual(
            self.changed_keys("settings.toml", "[quality]\n"), {"rust-tests", "playwright", "lint"}
        )

    def test_a_baukit_setting_changes_every_key(self):
        before = self.repository.keys()
        after = self.repository.keys(environment={"BAUKIT_FUZZ_SECONDS": "1"})
        self.assertTrue(all(before[name] != after[name] for name in before))

    def test_the_run_scope_changes_only_scoped_steps(self):
        self.repository.write("docs/a.md", "second commit")
        self.repository.commit()
        full = {"BAUKIT_GATE_MODE": "full", "BAUKIT_GATE_BASE": "", "BAUKIT_GATE_TOKENS": ""}
        before = self.repository.keys(environment=full)
        for environment in (
            {"BAUKIT_GATE_MODE": "affected"},
            {"BAUKIT_GATE_BASE": "HEAD"},
            {"BAUKIT_GATE_TOKENS": "backend"},
            {"BAUKIT_GATE_RUST_PACKAGES": "core"},
        ):
            after = self.repository.keys(environment={**full, **environment})
            changed = {name for name in before if before[name] != after[name]}
            self.assertEqual(changed, {"rust-tests", "playwright"}, environment)

    def test_scoped_steps_come_from_the_settings_too(self):
        settings = {"quality": {"cache": {"scoped": ["lint"]}}}
        before = self.repository.keys(settings=settings)
        after = self.repository.keys(
            settings=settings, environment={"BAUKIT_GATE_MODE": "affected"}
        )
        self.assertNotEqual(before["lint"], after["lint"])

    def test_a_tool_version_change_misses(self):
        before = self.repository.keys()
        after = self.repository.keys(prober=lambda command: f"0:{command} 2.0")
        self.assertTrue(all(before[name] != after[name] for name in before))

    def test_the_rustc_wrapper_keys_the_steps_that_probe_rust(self):
        settings = {"quality": {"cache": {"step_probes": {"playwright": ["node"]}}}}
        wrapper = Path(self.directory.name).parent / f"{Path(self.directory.name).name}-kache"
        self.addCleanup(wrapper.unlink)

        def keys_with(version):
            wrapper.write_text(f"#!/bin/sh\necho {version}\n")
            wrapper.chmod(0o755)
            environment = {"RUSTC_WRAPPER": str(wrapper)}
            return self.repository.keys(settings=settings, environment=environment)

        plain, old, new = self.repository.keys(settings=settings), keys_with("1"), keys_with("2")
        for before, after in ((plain, old), (old, new)):
            changed = {name for name in before if before[name] != after[name]}
            self.assertEqual(changed, {"rust-tests", "lint"})

    def test_a_missing_tool_is_part_of_the_key(self):
        before = self.repository.keys()
        after = self.repository.keys(prober=lambda command: results.ABSENT)
        self.assertTrue(all(before[name] != after[name] for name in before))

    def test_step_probes_limit_a_step_to_its_tools(self):
        probes = {"node": "node --version", "rustc": "rustc -vV"}
        settings = {"quality": {"cache": {"probes": probes, "step_probes": {"lint": ["node"]}}}}

        def prober(version):
            return lambda command: f"0:{version if command.startswith('rustc') else '20'}"

        before = self.repository.keys(settings=settings, prober=prober("1.95"))
        after = self.repository.keys(settings=settings, prober=prober("1.96"))
        changed = {name for name in before if before[name] != after[name]}
        self.assertEqual(changed, {"rust-tests", "playwright"})

    def test_an_opt_in_probe_keys_only_the_steps_that_name_it(self):
        probes = {"node": "node --version", "release": "git rev-list -n 1 v1"}
        cache = {
            "probes": probes,
            "opt_in_probes": ["release"],
            "step_probes": {"lint": ["release"]},
        }
        settings = {"quality": {"cache": cache}}

        def prober(tag_commit):
            return lambda command: f"0:{tag_commit if command.startswith('git') else '20'}"

        before = self.repository.keys(settings=settings, prober=prober("aaa"))
        after = self.repository.keys(settings=settings, prober=prober("bbb"))
        changed = {name for name in before if before[name] != after[name]}
        self.assertEqual(changed, {"lint"})

    def test_an_opt_in_probe_of_the_checkout_keys_a_pass_on_another_host(self):
        cache = {
            "probes": {"release": "git rev-list -n 1 v1"},
            "opt_in_probes": ["release"],
            "step_probes": {"lint": ["release"]},
        }
        settings = {"quality": {"cache": cache}}

        def host_key(tag_commit):
            opened, _ = self.repository.open(
                settings=settings, prober=lambda command: f"0:{tag_commit}"
            )
            opened.add_host("builder", ["lint"], {"release": results.ABSENT}, "")
            return opened.run_key("lint", ["builder"])

        self.assertEqual(host_key("aaa"), host_key("aaa"))
        self.assertNotEqual(host_key("aaa"), host_key("bbb"))

    def test_an_opt_in_probe_does_not_run_when_no_planned_step_names_it(self):
        calls = []

        def prober(command):
            calls.append(command)
            return "0:1"

        probes = {"node": "node --version", "release": "git rev-list -n 1 v1"}
        settings = {"quality": {"cache": {"probes": probes, "opt_in_probes": ["release"]}}}
        self.repository.keys(settings=settings, prober=prober)
        self.assertEqual(calls, ["node --version"])

    def test_each_probe_runs_once(self):
        calls = []

        def prober(command):
            calls.append(command)
            return "0:1"

        self.repository.keys(prober=prober)
        self.assertEqual(sorted(calls), sorted(results.DEFAULT_PROBES.values()))

    def test_host_sharing_variables_leave_the_keys_alone(self):
        environment = {
            "BAUKIT_GATE_CORES": "3",
            "BAUKIT_GATE_LOG_DIR": "/x",
            "BAUKIT_QA_DEVICE_OWNER_PID": "4242",
            "BAUKIT_GATE_RUN_ID": "0f3c",
            "BAUKIT_GATE_STEP": "android-build",
            "CARGO_HOME": "/y",
        }
        self.assertEqual(self.repository.keys(), self.repository.keys(environment=environment))

    def test_emulator_settings_key_only_the_emulator_steps(self):
        before = self.repository.keys(emulator_steps=["playwright"])
        after = self.repository.keys(
            emulator_steps=["playwright"], environment={"BAUKIT_QA_ANDROID_EMULATORS": "1"}
        )
        self.assertEqual({name for name in before if before[name] != after[name]}, {"playwright"})

    def test_runs_requested_at_different_times_share_the_keys(self):
        first = self.repository.keys(environment={"BAUKIT_GATE_REQUESTED_AT": "1000"})
        second = self.repository.keys(environment={"BAUKIT_GATE_REQUESTED_AT": "2000"})
        self.assertEqual(first, second)

    def test_the_base_resolves_to_a_commit(self):
        head = self.repository.git("rev-parse", "HEAD")
        scope = results.run_scope({"BAUKIT_GATE_BASE": "HEAD"}, self.repository.git)
        self.assertIn(f"BAUKIT_GATE_BASE={head}", scope)

    def test_an_empty_base_resolves_like_the_step_scripts(self):
        root = self.repository.git("rev-list", "--max-parents=0", "HEAD")
        scope = results.run_scope({}, self.repository.git)
        self.assertIn(f"BAUKIT_GATE_BASE={root}", scope)
        self.repository.write("docs/a.md", "next")
        self.repository.commit()
        scope = results.run_scope({}, self.repository.git)
        self.assertIn(f"BAUKIT_GATE_BASE={root}", scope)

    def test_a_step_that_starts_the_product_keys_on_all_of_its_code(self):
        def inputs(name, tokens, settings=None):
            classes = {
                "docs/a.md": frozenset(),
                "backend/Dockerfile": frozenset({"images"}),
                "backend/lib.rs": frozenset({"backend"}),
                "web/app.ts": frozenset({"web"}),
                "web/e2e/a.spec.ts": frozenset({"web-e2e"}),
                "mobile/app.ts": frozenset({"mobile"}),
                "deploy/values.yaml": frozenset({"deploy-values", "deploy-config"}),
            }
            spec = results.StepSpec(name, "selected", frozenset(tokens))
            return results.step_inputs(spec, classes, results.started_products(settings or {}))

        backend, web = ["backend/lib.rs"], ["web/app.ts", "web/e2e/a.spec.ts"]
        image, mobile, deploy = ["backend/Dockerfile"], ["mobile/app.ts"], ["deploy/values.yaml"]
        self.assertEqual(inputs("android-e2e", {"mobile"}), [*backend, *mobile])
        self.assertEqual(
            inputs("full-stack-e2e", {"stack"}), [*image, *backend, *deploy, *mobile, *web]
        )
        stack = {"quality": {"webkit_config": "e2e/playwright.stack.config.ts"}}
        tokens = {"web", "web-e2e"}
        self.assertEqual(inputs("webkit-repeats", tokens, stack), [*image, *backend, *deploy, *web])
        self.assertEqual(inputs("webkit-repeats", tokens), web)
        self.assertEqual(inputs("playwright", tokens, stack), web)

    def test_a_path_whose_glob_names_every_reader_is_no_input_of_a_started_product(self):
        classes = {
            "mobile/flow.yaml": frozenset({"android-e2e"}),
            "mobile/a.ts": frozenset({"mobile"}),
        }
        settings = {"quality": {"webkit_config": "stack.config.ts"}}
        started = results.started_products(settings)
        named = frozenset({"mobile/flow.yaml"})

        def inputs(name):
            spec = results.StepSpec(name, "selected", frozenset({name}))
            return results.step_inputs(spec, classes, started, named)

        self.assertEqual(inputs("full-stack-e2e"), ["mobile/a.ts"])
        self.assertEqual(inputs("android-e2e"), ["mobile/a.ts", "mobile/flow.yaml"])

    def test_a_new_release_tag_changes_only_the_contract_comparison(self):
        contract = results.StepSpec("contract-breaking", "always", frozenset({"fast"}))
        with unittest.mock.patch.object(sys.modules[__name__], "STEPS", [*STEPS, contract]):
            before = self.repository.keys()
            self.repository.git("tag", "v1.0.0")
            released = self.repository.keys()
            self.repository.git("tag", "unrelated")
            self.assertEqual(self.repository.keys(), released)
        changed = {name for name in before if before[name] != released[name]}
        self.assertEqual(changed, {"contract-breaking"})

    def test_never_steps_get_no_key(self):
        settings = {"quality": {"cache": {"never": ["rust-tests"]}}}
        cache, line = self.repository.open(settings=settings)
        self.assertNotIn("rust-tests", cache.keys)
        self.assertIsNone(cache.lookup("rust-tests"))
        self.assertFalse(cache.store("rust-tests", 5, Path("log")))
        self.assertIn("never cached: rust-tests", line)


class SwitchTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.repository = Repository(Path(self.directory.name))

    def tearDown(self):
        self.directory.cleanup()

    def assert_off(self, reason, **request):
        cache, line = self.repository.open(**request)
        self.assertIsNone(cache)
        self.assertEqual(line, f"cache: off ({reason}); every step runs")

    def test_untracked_files_turn_the_cache_off(self):
        self.repository.write("scratch.txt", "x")
        self.assert_off("the tree has uncommitted or untracked files")

    def test_modified_files_turn_the_cache_off(self):
        self.repository.write("backend/lib.rs", "edited")
        self.assert_off("the tree has uncommitted or untracked files")

    def test_no_cache_flag(self):
        self.assert_off("--no-cache", no_cache=True)

    def test_ci(self):
        self.assert_off("CI is set", environment={"CI": "true"})

    def test_environment_switch(self):
        self.assert_off("BAUKIT_GATE_CACHE=off", environment={"BAUKIT_GATE_CACHE": "off"})

    def test_step_history_is_shared_per_repository_unless_the_cache_is_off(self):
        def git(*arguments):
            return "https://example.invalid/repo.git" if "remote.origin.url" in arguments else None

        environment = {"XDG_CACHE_HOME": "/xdg"}
        path = results.shared_history_file(environment, git)
        self.assertEqual(
            path, Path("/xdg/baukit/gate-results") / results.repo_id(git) / "step-seconds.txt"
        )
        self.assertIsNone(results.shared_history_file({**environment, "CI": "true"}, git))
        off = {**environment, "BAUKIT_GATE_CACHE": "off"}
        self.assertIsNone(results.shared_history_file(off, git))

    def test_ssh_and_https_addresses_name_the_same_repository(self):
        for url in (
            "https://code.example.invalid/owner/repo.git",
            "https://user@code.example.invalid/owner/repo",
            "ssh://git@Code.example.invalid:22/owner/repo.git",
            "git@code.example.invalid:owner/repo.git",
        ):
            with self.subTest(url=url):
                name = results.repository_name(url)
                self.assertEqual(name, "code.example.invalid/owner/repo")
        self.assertEqual(results.repository_name("/srv/repo.git"), "/srv/repo.git")

    def test_a_path_dependency_outside_the_repository(self):
        settings = {"dependencies": {"baukit": {"source": "path", "path": "../baukit/rust"}}}
        self.assert_off(
            "dependencies.baukit is a path source outside this repository", settings=settings
        )


class StoreTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.repository = Repository(Path(self.directory.name))
        self.now = 1000.0
        self.cache, _ = self.repository.open(clock=lambda: self.now)

    def tearDown(self):
        self.directory.cleanup()

    def test_a_stored_pass_does_not_expire(self):
        self.assertIsNone(self.cache.lookup("rust-tests"))
        self.assertTrue(self.cache.store("rust-tests", 42, Path("logs/backend.log")))
        self.assertEqual(self.cache.stored, ["rust-tests"])
        entry = self.cache.lookup("rust-tests")
        self.assertEqual((entry.step, entry.seconds), ("rust-tests", 42))
        self.assertEqual(entry.commit, self.repository.git("rev-parse", "HEAD"))
        self.now += 365 * DAY
        self.assertIsNotNone(self.cache.lookup("rust-tests"))

    def test_entries_are_shared_by_worktrees_of_one_repository(self):
        self.cache.store("lint", 1, Path("log"))
        worktree = Path(self.directory.name) / "worktree"
        self.repository.git("worktree", "add", "-q", "--detach", str(worktree))
        other = Repository.__new__(Repository)
        other.root, other.git = worktree, git_in(worktree)
        request = self.repository.request()
        cache, line = results.open_cache(
            results.CacheRequest(
                request.steps,
                {},
                INPUTS,
                results.Machinery(worktree / "settings.toml", ()),
                request.environment,
                prober=request.prober,
            ),
            other.git,
            lambda: self.now,
        )
        self.assertIsNotNone(cache, line)
        self.assertEqual(cache.directory, self.cache.directory)
        self.assertIsNotNone(cache.lookup("lint"))

    def test_a_pass_on_other_hosts_counts_with_their_tool_versions(self):
        other = {name: "0:other 2.0" for name in results.probe_commands({})}
        for host in ("builder", "twin"):
            self.cache.add_host(host, ["rust-tests"], other, "")
        self.cache.add_host("old", ["rust-tests"], {**other, "rustc": "0:old 1.0"}, "")
        self.assertTrue(self.cache.store("rust-tests", 1, Path("log"), hosts=("builder", "twin")))
        self.assertIn(" on builder, twin, ", self.cache.lookup("rust-tests").describe(self.now))
        here = self.cache.entry_path("rust-tests", self.cache.keys["rust-tests"])
        self.assertFalse(here.exists())
        self.assertFalse(self.cache.store("rust-tests", 1, Path("log"), hosts=("builder", "old")))
        self.assertIn("its hosts have different tool versions", self.cache.notes[-1])

    def test_a_tree_that_changed_during_the_run_is_not_stored(self):
        self.repository.write("backend/lib.rs", "edited")
        self.assertFalse(self.cache.store("rust-tests", 1, Path("log")))
        self.assertEqual(self.cache.stored, [])
        self.assertIn("rust-tests not stored", self.cache.notes[0])
        self.assertIsNone(self.cache.lookup("rust-tests"))

    def test_a_moved_head_is_not_stored(self):
        self.repository.write("docs/a.md", "edited")
        self.repository.commit()
        self.assertFalse(self.cache.store("lint", 1, Path("log")))

    def test_a_corrupt_entry_is_a_miss(self):
        path = self.cache.entry_path("lint", self.cache.keys["lint"])
        path.parent.mkdir(parents=True)
        path.write_text("{not json")
        self.assertIsNone(self.cache.lookup("lint"))

    def test_concurrent_writes_leave_a_valid_file(self):
        def write(seconds):
            for _ in range(20):
                results.write_entry(
                    self.cache.entry_path("lint", self.cache.keys["lint"]),
                    results.Entry("lint", self.cache.keys["lint"], "abc", 1.0, seconds, "log"),
                )

        threads = [threading.Thread(target=write, args=(seconds,)) for seconds in range(8)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        data = json.loads(self.cache.entry_path("lint", self.cache.keys["lint"]).read_text())
        self.assertIn(data["seconds"], range(8))
        self.assertEqual(list(self.cache.directory.glob(".*.tmp")), [])


class ProviderTests(unittest.TestCase):
    class FakeCache:
        def __init__(self, names):
            self.names = names

        def lookup(self, name):
            return results.Entry(name, "k", "abc", 0.0, 1, "log") if name in self.names else None

    def test_a_running_step_keeps_its_providers_running(self):
        after = {"install": (), "check": ("install",), "fixture": ("check",), "lint": ()}
        cached = results.cached_steps(self.FakeCache({"install", "check", "lint"}), after)
        self.assertEqual(set(cached), {"lint"})

    def test_cached_dependents_keep_cached_providers(self):
        after = {"install": (), "check": ("install",)}
        cached = results.cached_steps(self.FakeCache({"install", "check"}), after)
        self.assertEqual(set(cached), {"install", "check"})

    def cached_with(self, playwright, after=None):
        """The cached passes when webkit-repeats passed because playwright ran its tests."""
        after = after or {"build": (), "playwright": ("build",), "webkit-repeats": ("playwright",)}
        counts = {
            "build": results.StepCounts(1, 0, ""),
            "playwright": playwright,
            "webkit-repeats": results.StepCounts(0, 0, "", covered_by="playwright"),
        }
        passes = {
            name: results.Entry(name, "k", "abc", 0.0, 1, "log", found)
            for name, found in counts.items()
            if found is not None
        }
        cache = self.FakeCache(())
        cache.lookup = passes.get
        return set(results.cached_steps(cache, after))

    def test_a_pass_through_another_step_counts_only_with_that_step(self):
        ran = results.StepCounts(20, 0, "", covered=12)
        self.assertEqual(self.cached_with(ran), {"build", "playwright", "webkit-repeats"})
        self.assertEqual(self.cached_with(None), set())
        self.assertEqual(self.cached_with(results.StepCounts(8, 0, "")), set())
        self.assertEqual(self.cached_with(ran, {"webkit-repeats": ("playwright",)}), set())


class SettingsTests(unittest.TestCase):
    def test_unknown_names_are_errors(self):
        self.assertIsNone(results.settings_error({}, ["a"]))
        cases = (
            ({"never": ["b"]}, "gate: quality.cache.never names unknown steps: b"),
            ({"scoped": ["b"]}, "gate: quality.cache.scoped names unknown steps: b"),
            ({"step_probes": {"b": []}}, "gate: quality.cache.step_probes names unknown steps: b"),
            (
                {"step_probes": {"a": ["gcc"]}},
                "gate: quality.cache.step_probes names unknown probes: gcc",
            ),
            (
                {"opt_in_probes": ["tag"]},
                "gate: quality.cache.opt_in_probes names unknown probes: tag",
            ),
            (
                {"probes": {"x": ""}},
                "gate: quality.cache.probes maps each probe name to a shell command",
            ),
        )
        for cache, error in cases:
            self.assertEqual(results.settings_error({"quality": {"cache": cache}}, ["a"]), error)


class ScopedStepTests(unittest.TestCase):
    def test_finds_steps_that_read_the_run_scope(self):
        script = textwrap.dedent("""\
            step_lint() { cargo clippy; }
            step_unit() { vitest --changed "$BAUKIT_GATE_BASE"; }
            step_rust_tests() {
              if [ "$gate_mode" = affected ]; then
                echo narrow
              fi
            }
            step_build() {
              cargo build
            }
        """)
        self.assertEqual(results.scope_reading_steps(script), {"unit", "rust-tests"})

    def test_every_step_of_this_gate_that_reads_the_scope_is_scoped(self):
        script = SCRIPTS / "quality-gate.sh"
        if not script.exists():
            self.skipTest("no quality-gate.sh next to the gate")
        manifest = SCRIPTS.parent / "baukit.toml"
        settings = tomllib.loads(manifest.read_text()) if manifest.exists() else {}
        covered = results.scoped_steps(settings) | results.never_steps(settings)
        self.assertEqual(results.scope_reading_steps(script.read_text()) - covered, set())


class ProbeTests(unittest.TestCase):
    def test_output_and_exit_status_are_recorded(self):
        self.assertEqual(results.run_probe("echo 1.2.3"), "0:1.2.3")
        self.assertEqual(results.run_probe("echo partial; exit 1"), "1:partial")

    def test_a_missing_tool_is_absent(self):
        self.assertEqual(results.run_probe("no-such-tool-for-the-gate --version"), results.ABSENT)

    def test_a_hanging_probe_times_out(self):
        original = results.PROBE_TIMEOUT_SECONDS
        results.PROBE_TIMEOUT_SECONDS = 0.2
        try:
            self.assertEqual(results.run_probe("sleep 5"), "timeout")
        finally:
            results.PROBE_TIMEOUT_SECONDS = original

    def test_age_text(self):
        self.assertEqual(results.age_text(5), "5 s ago")
        self.assertEqual(results.age_text(125), "2 min ago")
        self.assertEqual(results.age_text(7200), "2 h ago")
        self.assertEqual(results.age_text(3 * DAY), "3 d ago")


class GateRunTests(unittest.TestCase):
    STEPS = (
        "install fast - always -",
        "build web install selected web",
        "unit web build selected -",
    )

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        self.repository = Repository(self.root / "repo")
        self.repository.write(".gitignore", "logs/\nran\n")
        self.write_settings()
        self.repository.write("steps.sh", self.script())
        self.repository.commit()

    def tearDown(self):
        self.directory.cleanup()

    def write_settings(self, cache="", backend='"backend/**" = ["backend"]\n'):
        self.repository.write(
            "settings.toml",
            f'[quality.affected]\n"docs/**" = []\n"web/**" = ["web"]\n{backend}'
            f'[quality.cache]\n{cache}[quality.cache.probes]\ntool = "echo $GATE_TOOL_VERSION"\n',
        )

    def script(self):
        lines = " ".join(repr(line) for line in self.STEPS)
        return textwrap.dedent(f"""\
            if [ "$1" = --list-steps ]; then
              printf '%s\\n' {lines}; exit 0
            fi
            echo "$2" >> ran
            [ "$2" != unit ] || [ ! -f fail-unit ] || exit 3
        """)

    def run_gate(self, *extra, environment=None, scripts=SCRIPTS):
        ran = self.repository.root / "ran"
        ran.unlink(missing_ok=True)
        result = subprocess.run(
            [
                sys.executable,
                str(scripts / "gate.py"),
                "run",
                "--script",
                "sh steps.sh",
                "--settings",
                "settings.toml",
                "--log-dir",
                "logs",
                *extra,
            ],
            cwd=self.repository.root,
            capture_output=True,
            text=True,
            check=False,
            env={
                "PATH": os.environ["PATH"],
                "RUSTC_WRAPPER": "",
                "BAUKIT_GATE_ADMISSION": "off",
                "HOME": str(self.root),
                "XDG_CACHE_HOME": str(self.root / "cache"),
                "PYTHONPATH": os.pathsep.join(sys.path),
                "PYTHONDONTWRITEBYTECODE": "1",
                "BAUKIT_GATE_CORES": "2",
                "BAUKIT_GATE_DISK_FLOOR_GB": "0",
                "GATE_TOOL_VERSION": "1.0",
                **(environment or {}),
            },
        )
        order = ran.read_text().split() if ran.exists() else []
        return result, order

    def test_a_changed_gate_module_reruns_every_step_and_a_changed_test_of_it_none(self):
        scripts = self.root / "scripts"
        scripts.mkdir()
        for module in SCRIPTS.glob("*.py"):
            shutil.copy(module, scripts)
        self.run_gate(scripts=scripts)
        with (scripts / "gate_sched.test.py").open("a") as test:
            test.write("\nCHANGED = True\n")
        self.assertEqual(self.run_gate(scripts=scripts)[1], [])
        with (scripts / "gate_sched.py").open("a") as module:
            module.write("\nCHANGED = True\n")
        self.assertEqual(self.run_gate(scripts=scripts)[1], ["install", "build", "unit"])

    def test_a_second_run_skips_passed_steps_until_an_input_changes(self):
        first, order = self.run_gate()
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        self.assertEqual(order, ["install", "build", "unit"])
        self.assertIn("gate: unit pass stored in the result cache", first.stdout)

        plan, order = self.run_gate("--plan")
        self.assertEqual(order, [])
        self.assertRegex(plan.stdout, r"gate:   web/unit \(full gate; cached, passed at \w{7}, ")

        second, order = self.run_gate()
        self.assertEqual(second.returncode, 0, second.stdout + second.stderr)
        self.assertEqual(order, [])
        self.assertRegex(second.stdout, r"gate: \[web\] unit cached \(passed at \w{7}, \d+ s ago\)")
        self.assertIn("gate: steps", second.stdout)
        history = (self.repository.root / "logs/step-seconds.txt").read_text()
        self.assertRegex(history, r"(?m)^unit [1-9]\d*$")
        timings = (self.repository.root / "logs/timings.txt").read_text()
        self.assertNotRegex(timings, r"(?m)^unit ")

        self.repository.write("web/app.ts", "edited")
        self.repository.commit()
        third, order = self.run_gate()
        self.assertEqual(third.returncode, 0, third.stdout + third.stderr)
        self.assertEqual(order, ["install", "build", "unit"])

        self.repository.write("backend/lib.rs", "edited")
        self.repository.commit()
        fourth, order = self.run_gate()
        self.assertEqual(order, ["install"])
        self.assertRegex(fourth.stdout, r"\[web\] build cached")

    def test_a_cached_step_keeps_its_counts(self):
        counter = f'{sys.executable} {SCRIPTS / "gate_counts.py"} "$@"'
        counted = textwrap.dedent(f"""\
            BAUKIT_GATE_COUNTS=$BAUKIT_GATE_LOG_DIR/counts/$2
            export BAUKIT_GATE_COUNTS
            mkdir -p "$BAUKIT_GATE_LOG_DIR/counts"
            count() (
              {counter}
            )
            case $2 in
              install) count uncounted "installs packages" ;;
              *) count checked 7 files; count skipped 2 "too large" ;;
            esac
            count finish "$2" settings.toml
        """)
        self.repository.write("steps.sh", self.script() + counted)
        self.repository.commit()
        first, _ = self.run_gate()
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        self.assertRegex(first.stdout, r"unit passed in \d+ s; checked 7, skipped 2 \(7 files; ")
        uncounted = "gate: steps that cannot count what they checked: install (installs packages)"
        self.assertIn(uncounted, first.stdout)

        second, order = self.run_gate()
        self.assertEqual(order, [])
        self.assertRegex(second.stdout, r"unit cached \(passed at .* ago; checked 7, skipped 2 ")
        self.assertIn(uncounted, second.stdout)
        timings = json.loads((self.repository.root / "logs/timings.json").read_text())
        unit = next(step for step in timings["steps"] if step["name"] == "unit")
        self.assertEqual((unit["counts"]["checked"], unit["counts"]["skipped"]), (7, 2))

    def test_a_step_that_did_not_do_its_check_never_looks_like_a_pass(self):
        counter = f"{sys.executable} {SCRIPTS / 'gate_counts.py'}"
        counted = textwrap.dedent(f"""\
            BAUKIT_GATE_COUNTS=$BAUKIT_GATE_LOG_DIR/counts/$2
            export BAUKIT_GATE_COUNTS
            mkdir -p "$BAUKIT_GATE_LOG_DIR/counts"
            kind="checked 1 files"
            [ "$2" != build ] || kind="untested its build took too long"
            {counter} $kind && {counter} finish "$2" settings.toml
        """)
        self.repository.write("steps.sh", self.script() + counted)
        self.repository.commit()
        for _ in range(2):
            result, order = self.run_gate()
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("build", order)
            self.assertRegex(result.stdout, r"\[web\] build not tested: its build took too long, a")
            self.assertNotRegex(result.stdout, r"build (passed|pass stored|cached)")
            self.assertEqual(
                result.stdout.splitlines()[-1],
                "gate: NOT TESTED: build (its build took too long)",
            )
        timings = json.loads((self.repository.root / "logs/timings.json").read_text())
        statuses = {step["name"]: step["status"] for step in timings["steps"]}
        self.assertEqual((statuses["build"], statuses["unit"]), ("not tested", "passed"))
        self.repository.write("fail-unit", "")
        failed, _ = self.run_gate()
        self.assertEqual(failed.returncode, 1)
        self.assertIn("NOT TESTED: build", failed.stdout.splitlines()[-1])

    def test_settings_cannot_allow_an_unknown_step_to_be_empty(self):
        self.write_settings(backend='[quality.allow_empty]\nunti = "typo"\n')
        self.repository.commit()
        result, order = self.run_gate()
        self.assertEqual((result.returncode, order), (2, []))
        self.assertIn("quality.allow_empty names unknown steps: unti", result.stderr)

    def test_an_affected_pass_counts_for_the_next_full_run(self):
        self.write_settings(backend="")
        self.repository.commit()
        self.repository.write("web/app.ts", "edited")
        self.repository.commit()
        affected, order = self.run_gate("--affected", "HEAD~1")
        self.assertEqual(affected.returncode, 0, affected.stdout + affected.stderr)
        self.assertEqual(order, ["install", "build", "unit"])
        self.assertIn("gate: mode affected", affected.stdout)
        full, order = self.run_gate()
        self.assertEqual(full.returncode, 0, full.stdout + full.stderr)
        self.assertEqual(order, [])
        self.assertIn("gate: 3 of 3 steps came from the result cache, 0 passes stored", full.stdout)
        stats = json.loads((self.repository.root / "logs/cache-stats.json").read_text())
        self.assertEqual(stats["cached"], ["build", "install", "unit"])
        self.assertEqual(stats["planned"], 3)

    def test_a_tool_version_change_reruns_every_step(self):
        first, _ = self.run_gate()
        self.assertIn(
            "gate: 0 of 3 steps came from the result cache, 3 passes stored", first.stdout
        )
        _, order = self.run_gate()
        self.assertEqual(order, [])
        _, order = self.run_gate(environment={"GATE_TOOL_VERSION": "1.1"})
        self.assertEqual(order, ["install", "build", "unit"])

    def test_never_cached_steps_always_run(self):
        self.write_settings('never = ["install"]\n')
        self.repository.commit()
        self.run_gate()
        second, order = self.run_gate()
        self.assertEqual(order, ["install"])
        self.assertNotIn("gate: install pass stored", second.stdout)

    def test_a_pass_whose_step_asks_for_it_is_not_stored(self):
        self.repository.write(
            "steps.sh",
            self.script() + '[ ! -f idle ] || [ "$2" != unit ] || '
            'touch "$BAUKIT_GATE_LOG_DIR/unit.no-store"\n',
        )
        self.repository.write(".gitignore", "logs/\nran\nidle\n")
        self.repository.commit()
        idle = self.repository.root / "idle"
        idle.touch()
        first, _ = self.run_gate()
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        self.assertIn("gate: unit pass not stored", first.stdout)
        idle.unlink()
        second, order = self.run_gate()
        self.assertIn("unit", order)
        self.assertIn("gate: unit pass stored in the result cache", second.stdout)
        self.assertEqual(self.run_gate()[1], [])

    def test_failures_are_not_stored(self):
        self.repository.write("fail-unit", "")
        self.repository.write(".gitignore", "logs/\nran\nfail-unit\n")
        self.repository.commit()
        first, order = self.run_gate()
        self.assertEqual(first.returncode, 1)
        self.assertEqual(order, ["install", "build", "unit"])
        stored = sorted(path.name.partition("-")[0] for path in self.root.glob("cache/**/*.json"))
        self.assertEqual(stored, ["build", "install"])
        second, order = self.run_gate()
        self.assertEqual(second.returncode, 1)
        self.assertEqual(order, ["install", "build", "unit"])

    def test_no_cache_and_ci_run_every_step(self):
        self.run_gate()
        for extra, environment in ((("--no-cache",), None), ((), {"CI": "true"})):
            result, order = self.run_gate(*extra, environment=environment)
            self.assertEqual(order, ["install", "build", "unit"])
            self.assertIn("cache: off (", result.stdout)

    def test_a_dirty_tree_neither_reads_nor_writes(self):
        self.run_gate()
        self.repository.write("scratch.txt", "x")
        result, order = self.run_gate()
        self.assertEqual(order, ["install", "build", "unit"])
        self.assertIn("cache: off (the tree has uncommitted or untracked files)", result.stdout)
        self.assertNotIn("stored in the result cache", result.stdout)


if __name__ == "__main__":
    unittest.main()
