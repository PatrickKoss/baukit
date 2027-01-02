import contextlib
import fcntl
import importlib.util
import io
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import textwrap
import threading
import time
import unittest
import unittest.mock
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("gate.py")
spec = importlib.util.spec_from_file_location("gate", SCRIPT)
gate = importlib.util.module_from_spec(spec)
sys.modules["gate"] = gate
spec.loader.exec_module(gate)
gate_results = sys.modules["gate_results"]
gate_admission = sys.modules["gate_admission"]
gate_processes = sys.modules["gate_processes"]
gate_sched = sys.modules["gate_sched"]
GIB_KIB = 1024 * 1024
MAX_PID_ORDER_ATTEMPTS = 50

STEPS = gate.parse_steps(
    textwrap.dedent("""
    rust-fmt fast - always -
    openapi fast - always -
    rust-clippy backend - always -
    rust-tests backend rust-clippy selected -
    images images - selected -
    web-build web openapi selected web-e2e
    web-unit web web-build selected -
    playwright web web-build selected web-e2e,playwright
    mobile-unit mobile - selected -
    android-e2e mobile mobile-unit selected native
    drift-only fast openapi affected -
""")
)

AFFECTED = {
    "backend/crates/**": ["backend"],
    "web/src/**": ["web"],
    "web/e2e/tests/**": ["web-e2e"],
    "mobile/src/**": ["mobile-unit"],
    "mobile/app.config.ts": ["mobile"],
    "docs/**": [],
}

SHARED = list(gate.GENERIC_SHARED) + ["backend/openapi.json"]


def names(planned):
    return [item.step.name for item in planned]


class MatcherTests(unittest.TestCase):
    def test_globs(self):
        self.assertTrue(gate.matches("backend/crates/**", "backend/crates/a/src/lib.rs"))
        self.assertTrue(gate.matches("**/Cargo.lock", "Cargo.lock"))
        self.assertTrue(gate.matches("**/Cargo.lock", "backend/Cargo.lock"))
        self.assertTrue(gate.matches("web/*.ts", "web/vite.config.ts"))
        self.assertFalse(gate.matches("web/*.ts", "web/src/main.ts"))
        self.assertFalse(gate.matches("docs/**", "docsx/a.md"))

    def test_one_crate_change_selects_backend(self):
        selection = gate.select(["backend/crates/a/src/lib.rs"], AFFECTED, SHARED)
        self.assertFalse(selection.full)
        self.assertEqual(
            names(gate.plan(STEPS, selection)),
            ["rust-fmt", "openapi", "rust-clippy", "rust-tests", "drift-only"],
        )

    def test_web_only_change_skips_backend_and_mobile(self):
        selection = gate.select(["web/src/App.tsx"], AFFECTED, SHARED)
        self.assertEqual(
            names(gate.plan(STEPS, selection)),
            [
                "rust-fmt",
                "openapi",
                "rust-clippy",
                "web-build",
                "web-unit",
                "playwright",
                "drift-only",
            ],
        )

    def test_spec_change_selects_only_browser_steps(self):
        selection = gate.select(["web/e2e/tests/qa-axe.spec.ts"], AFFECTED, SHARED)
        self.assertEqual(
            names(gate.plan(STEPS, selection)),
            ["rust-fmt", "openapi", "rust-clippy", "web-build", "playwright", "drift-only"],
        )

    def test_mobile_source_change_skips_android(self):
        selection = gate.select(["mobile/src/screen.tsx"], AFFECTED, SHARED)
        self.assertNotIn("android-e2e", names(gate.plan(STEPS, selection)))
        self.assertIn("mobile-unit", names(gate.plan(STEPS, selection)))

    def test_native_configuration_change_runs_android(self):
        selection = gate.select(["mobile/app.config.ts"], AFFECTED, SHARED)
        self.assertIn("android-e2e", names(gate.plan(STEPS, selection)))

    def test_maestro_only_change_selects_the_android_steps_in_any_lane(self):
        steps = gate.parse_steps(
            textwrap.dedent("""
            mobile-unit mobile - selected -
            android-build native mobile-unit selected -
            android-e2e native android-build selected -
        """)
        )
        affected = {"mobile/.maestro/**": ["mobile", "android-build", "android-e2e"]}
        selection = gate.select(["mobile/.maestro/smoke.yaml"], affected, SHARED)
        self.assertEqual(
            names(gate.plan(steps, selection)), ["mobile-unit", "android-build", "android-e2e"]
        )

    def test_a_replacing_glob_leaves_out_the_wider_ones(self):
        affected = {
            "mobile/**": ["mobile"],
            "mobile/flows/**": ["android-e2e"],
            "mobile/flows/screens*": ["mobile-unit"],
        }
        flow, screens = "mobile/flows/smoke.yaml", "mobile/flows/screens.yaml"
        replaces = ("mobile/flows/**",)

        def tokens(*paths, replaces=replaces, shared=SHARED):
            selection = gate.select(list(paths), affected, shared, (), replaces)
            return "full" if selection.full else selection.tokens

        self.assertEqual(tokens(flow, replaces=()), {"mobile", "android-e2e"})
        self.assertEqual(tokens(flow), {"android-e2e"})
        self.assertEqual(tokens(screens), {"android-e2e", "mobile-unit"})
        self.assertEqual(tokens(flow, "mobile/src/a.ts"), {"mobile", "android-e2e"})
        self.assertEqual(tokens(flow, shared=["mobile/flows/smoke.yaml"]), "full")

    def test_every_view_of_a_path_honors_the_replacing_globs(self):
        settings = {
            "quality": {
                "affected": {"mobile/**": ["mobile"], "mobile/flows/**": ["android-e2e"]},
                "affected_replaces": ["mobile/flows/**"],
            }
        }
        flow = "mobile/flows/smoke.yaml"
        inputs = gate.input_map(settings)
        self.assertEqual(inputs.tokens_of(flow), {"android-e2e"})
        self.assertTrue(inputs.names_every_reader(flow))
        self.assertFalse(inputs.names_every_reader("mobile/src/a.ts"))
        self.assertFalse(inputs.names_every_reader("unmapped"))
        self.assertEqual(gate.tier_selection([flow], settings, "main").tokens, {"android-e2e"})

    def test_a_replacing_glob_must_be_an_affected_glob(self):
        settings = {"quality": {"affected": {"a/**": []}, "affected_replaces": ["a/**", "b/**"]}}
        self.assertIn("b/**", gate.replacing_globs_error(settings))
        settings["quality"]["affected"]["b/**"] = []
        self.assertIsNone(gate.replacing_globs_error(settings))

    def test_shared_paths_run_the_full_gate(self):
        for path in (
            "backend/Cargo.lock",
            "web/pnpm-lock.yaml",
            "backend/migrations/0002_x.sql",
            "baukit.toml",
            "limits.json",
            "scripts/quality-gate.sh",
            "backend/openapi.json",
        ):
            with self.subTest(path=path):
                selection = gate.select(["web/src/App.tsx", path], AFFECTED, SHARED)
                self.assertTrue(selection.full)
                self.assertIn("shared path", selection.reasons[0])
                self.assertNotIn("drift-only", names(gate.plan(STEPS, selection)))
                self.assertIn("android-e2e", names(gate.plan(STEPS, selection)))

    def test_specific_affected_glob_wins_over_a_shared_glob(self):
        affected = {**AFFECTED, "scripts/fuzz.sh": ["fuzz"], "backend/Cargo.lock": ["backend"]}
        for path, token in (("scripts/fuzz.sh", "fuzz"), ("backend/Cargo.lock", "backend")):
            with self.subTest(path=path):
                selection = gate.select([path], affected, SHARED)
                self.assertFalse(selection.full, selection.reasons)
                self.assertEqual(selection.tokens, {token})

    def test_unmapped_scripts_file_still_runs_the_full_gate(self):
        affected = {**AFFECTED, "scripts/fuzz.sh": ["fuzz"]}
        selection = gate.select(["scripts/quality-gate.sh"], affected, SHARED)
        self.assertTrue(selection.full)
        self.assertIn("matches shared path scripts/**", selection.reasons[0])

    def test_lockfile_escalates_unless_its_own_glob_names_it(self):
        affected = {**AFFECTED, "backend/**": ["backend"], "backend/Cargo.lock": ["backend"]}
        self.assertFalse(gate.select(["backend/Cargo.lock"], affected, SHARED).full)
        self.assertTrue(gate.select(["backend/fuzz/Cargo.lock"], affected, SHARED).full)
        self.assertTrue(gate.select(["backend/.cargo/config.toml"], affected, SHARED).full)

    def test_an_equal_or_wider_affected_glob_does_not_override_a_shared_glob(self):
        for glob in ("scripts/**", "**", "*/**"):
            with self.subTest(glob=glob):
                selection = gate.select(["scripts/x.sh"], {glob: ["backend"]}, SHARED)
                self.assertTrue(selection.full)

    def test_docs_only_paths_skip_shared_and_affected_globs(self):
        docs_only = ("scripts/**/README.md", "backend/CHANGELOG.md")
        changed = ["scripts/README.md", "backend/CHANGELOG.md"]
        selection = gate.select(changed, AFFECTED, SHARED, docs_only)
        self.assertFalse(selection.full, selection.reasons)
        self.assertEqual(selection.tokens, set())
        self.assertIn("docs_only", selection.reasons[0])

    def test_docs_only_leaves_other_changed_paths_alone(self):
        selection = gate.select(
            ["scripts/README.md", "scripts/x.sh"], AFFECTED, SHARED, ("scripts/**/*.md",)
        )
        self.assertTrue(selection.full)

    def test_docs_only_paths_read_the_quality_setting(self):
        self.assertEqual(gate.docs_only_paths({}), ())
        self.assertEqual(gate.docs_only_paths({"quality": {"docs_only": ["a.md"]}}), ("a.md",))

    def test_narrows_compares_wildcards_by_reach(self):
        self.assertTrue(gate.narrows("scripts/fuzz.sh", "scripts/**"))
        self.assertTrue(gate.narrows("rust/verus/**/Cargo.lock", "**/Cargo.lock"))
        self.assertTrue(gate.narrows("docs/migrations/**", "**/migrations/**"))
        self.assertTrue(gate.narrows("a/*/b", "a/**"))
        self.assertFalse(gate.narrows("a/**", "a/*"))
        self.assertFalse(gate.narrows("a/*", "a/*.py"))
        self.assertFalse(gate.narrows("a/*", "a/?"))
        self.assertFalse(gate.narrows("backend/**", "**/Cargo.lock"))
        self.assertFalse(gate.narrows("scripts/**", "scripts/**"))

    def test_unmatched_path_runs_the_full_gate(self):
        selection = gate.select(["README.md"], AFFECTED, SHARED)
        self.assertTrue(selection.full)
        self.assertIn("matches no quality.affected glob", selection.reasons[0])

    def test_docs_only_change_runs_fast_checks(self):
        selection = gate.select(["docs/a.md"], AFFECTED, SHARED)
        self.assertEqual(
            names(gate.plan(STEPS, selection)), ["rust-fmt", "openapi", "rust-clippy", "drift-only"]
        )

    def test_unknown_tokens_are_reported(self):
        self.assertEqual(
            gate.unknown_tokens({"a/**": ["backend", "playwright:@auth", "nope"]}, STEPS), ["nope"]
        )

    def test_shared_paths_include_openapi_and_extra_entries(self):
        settings = {
            "openapi": {"schema": "backend/openapi.json", "consumers": ["web/src/api.d.ts"]},
            "quality": {"shared": ["deploy/**"]},
        }
        paths = gate.shared_paths(settings)
        for expected in (
            "backend/openapi.json",
            "backend/mcp-tools.json",
            "web/src/api.d.ts",
            "deploy/**",
        ):
            self.assertIn(expected, paths)


class ChangedFileTests(unittest.TestCase):
    def git(self, *arguments):
        subprocess.run(
            ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *arguments],
            cwd=self.root,
            check=True,
            capture_output=True,
        )

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(self.root)
        self.git("init", "-q", "-b", "main")
        source = self.root / "backend/crates/domain/src/money.rs"
        source.parent.mkdir(parents=True)
        source.write_text("pub fn total(items: &[u64]) -> u64 {\n    items.iter().sum()\n}\n")
        self.git("add", "-A")
        self.git("commit", "-qm", "base")
        self.git("checkout", "-qb", "branch")

    def move(self, target):
        (self.root / target).parent.mkdir(parents=True, exist_ok=True)
        self.git("mv", "backend/crates/domain/src/money.rs", target)
        return gate.changed_files("main")

    def test_a_file_moved_out_of_a_crate_selects_the_lane_it_left(self):
        for commit in (False, True):
            with self.subTest(commit=commit):
                changed = self.move("docs/money.rs")
                if commit:
                    self.git("commit", "-qm", "move")
                    changed = gate.changed_files("main")
                self.assertEqual(changed, ["backend/crates/domain/src/money.rs", "docs/money.rs"])
                self.assertEqual(gate.select(changed, AFFECTED, SHARED).tokens, {"backend"})
                if not commit:
                    self.git("reset", "-q", "--hard")

    def test_a_file_moved_between_crates_selects_both(self):
        changed = self.move("backend/crates/api/src/money.rs")
        members = {"domain": "backend/crates/domain", "api": "backend/crates/api"}
        self.assertEqual(gate.affected_packages(changed, "backend", members, {}), ["api", "domain"])


class StepTableTests(unittest.TestCase):
    def test_rejects_unknown_dependencies_and_modes(self):
        with self.assertRaises(ValueError):
            gate.parse_steps("a fast b always -\n")
        with self.assertRaises(ValueError):
            gate.parse_steps("a fast - sometimes -\n")
        with self.assertRaises(ValueError):
            gate.parse_steps("a fast - always -\na web - always -\n")


class RustScopeTests(unittest.TestCase):
    MEMBERS = {"domain": "backend/crates/domain", "api": "backend/crates/api"}
    DEPENDENTS = {"domain": {"api"}, "api": set()}

    def scope(self, tokens, *changed):
        return gate.rust_scope(
            list(changed), frozenset(tokens), "backend", self.MEMBERS, self.DEPENDENTS
        )

    def test_a_changed_crate_names_itself_and_its_dependents(self):
        for tokens in ({"backend"}, {"kani"}, {"rust-tests", "kani"}, {"another-step"}):
            with self.subTest(tokens=tokens):
                changed = self.scope(tokens, "backend/crates/domain/src/lib.rs", "web/src/a.ts")
                self.assertEqual(changed, "api domain")

    def test_a_file_of_the_workspace_itself_means_every_crate(self):
        for tokens in ({"backend"}, {"kani"}, {"rust-tests"}):
            for path in ("backend/Cargo.toml", "backend/crates/gone/src/lib.rs", "api.graphql"):
                with self.subTest(tokens=tokens, path=path):
                    self.assertEqual(self.scope(tokens, path), "all")

    def test_a_change_that_selects_no_rust_code_means_no_crate(self):
        self.assertEqual(self.scope({"images"}, "backend/Dockerfile"), "none")
        self.assertEqual(self.scope({"web"}, "web/src/a.ts"), "none")
        self.assertEqual(self.scope(set(), "backend/crates/api/README.md"), "none")

    def test_the_run_states_all_or_none(self):
        def stated(mode, tokens, changed, workspace="missing/Cargo.toml"):
            environment = {}
            selection = gate.Selection(mode == "full", [], frozenset(tokens))
            line = gate.rust_packages(workspace, mode, selection, changed, environment)
            return environment["BAUKIT_GATE_RUST_PACKAGES"], line

        self.assertEqual(stated("full", (), []), ("all", None))
        self.assertEqual(stated("affected", ("backend",), ["x"], None), ("all", None))
        unrelated = stated("affected", ("web",), ["web/src/a.ts"])
        self.assertEqual(unrelated, ("none", "rust packages: none"))


class PackageTests(unittest.TestCase):
    def metadata(self, root):
        def package(name, directory, dependencies=()):
            return {
                "id": name,
                "name": name,
                "manifest_path": str(root / directory / "Cargo.toml"),
                "dependencies": [
                    {"name": dependency, "path": str(root / dependency)}
                    for dependency in dependencies
                ],
            }

        packages = [
            package("domain", "backend/crates/domain"),
            package("services", "backend/crates/services", ["domain"]),
            package("api", "backend/crates/api", ["services"]),
            package("tools", "backend/crates/tools"),
        ]
        return {"packages": packages, "workspace_members": [item["id"] for item in packages]}

    def test_reverse_dependencies_follow_the_changed_crate(self):
        root = Path("/repo")
        members, dependents = gate.workspace_members(self.metadata(root), root)
        self.assertEqual(
            gate.affected_packages(
                ["backend/crates/domain/src/lib.rs"], "backend", members, dependents
            ),
            ["api", "domain", "services"],
        )
        self.assertEqual(
            gate.affected_packages(
                ["backend/crates/tools/src/lib.rs"], "backend", members, dependents
            ),
            ["tools"],
        )
        self.assertIsNone(
            gate.affected_packages(["backend/Cargo.toml"], "backend", members, dependents)
        )


class WorkerTests(unittest.TestCase):
    def test_cores_split_across_heavy_lanes(self):
        self.assertEqual(gate.split_workers(12, 4, None, 1024), 3)
        self.assertEqual(gate.split_workers(12, 0, None, 1024), 12)
        self.assertEqual(gate.split_workers(2, 4, None, 1024), 1)

    def test_total_memory_sets_a_floor_per_worker(self):
        self.assertEqual(gate.split_workers(24, 2, 8192, 1024), 4)
        self.assertEqual(gate.split_workers(24, 2, 65536, 1024), 12)

    def test_heavy_lanes_skip_fast_checks(self):
        planned = gate.plan(STEPS, gate.Selection(True, []))
        self.assertEqual(gate.heavy_lanes(planned), ["backend", "images", "web", "mobile"])

    def test_total_memory_reads_meminfo(self):
        with tempfile.TemporaryDirectory() as directory:
            meminfo = Path(directory) / "meminfo"
            meminfo.write_text("MemTotal:       47185920 kB\nCommitted_AS:   99999999 kB\n")
            self.assertEqual(gate.total_memory_mb(meminfo), 46080)

    def test_worker_caps_clamp_their_variables(self):
        environment = {}
        gate.worker_environment(environment, 9, {"E2E_WORKERS": 3, "CARGO_BUILD_JOBS": 12})
        self.assertEqual(environment["E2E_WORKERS"], "3")
        self.assertEqual(environment["CARGO_BUILD_JOBS"], "9")
        self.assertEqual(environment["VITEST_MAX_WORKERS"], "9")
        gate.worker_environment(environment, 0, {"E2E_WORKERS": 4})
        self.assertEqual(environment["E2E_WORKERS"], "1")

    def test_nextest_threads_follow_their_setting_and_not_the_core_grant(self):
        environment = {}
        gate.worker_environment(environment, 2, nextest=6)
        self.assertEqual(environment["NEXTEST_TEST_THREADS"], "6")
        self.assertEqual(environment["RUST_TEST_THREADS"], "2")
        gate.worker_environment(environment, 2, {"NEXTEST_TEST_THREADS": 3}, nextest=6)
        self.assertEqual(environment["NEXTEST_TEST_THREADS"], "3")

    def test_browser_workers_stop_at_the_default_cap_unless_the_product_sets_one(self):
        default = gate.DEFAULT_WORKER_CAPS["E2E_WORKERS"]
        self.assertEqual(default, 4)
        environment = {}
        gate.worker_environment(environment, 2 * default + 4)
        self.assertEqual(environment["E2E_WORKERS"], str(default))
        self.assertEqual(environment["VITEST_MAX_WORKERS"], str(2 * default + 4))
        gate.worker_environment(environment, 2 * default + 4, {"E2E_WORKERS": default + 2})
        self.assertEqual(environment["E2E_WORKERS"], str(default + 2))

    def test_a_browser_worker_takes_two_cores_of_the_step(self):
        for cores, workers in ((1, "1"), (2, "1"), (3, "1"), (4, "2"), (7, "3"), (8, "4")):
            with self.subTest(cores=cores):
                environment = {}
                gate.worker_environment(environment, cores)
                self.assertEqual(environment["E2E_WORKERS"], workers)
                self.assertEqual(environment["VITEST_MAX_WORKERS"], str(cores))

    def test_worker_caps_reject_unknown_names_and_non_positive_values(self):
        def error(caps):
            return gate.worker_caps_error({"gate": {"worker-caps": caps}})

        self.assertIsNone(error({"E2E_WORKERS": 4}))
        self.assertIn("unknown variable PLAYWRIGHT", error({"PLAYWRIGHT": 4}))
        for value in (0, -1, "4", True):
            with self.subTest(value=value):
                self.assertIn("must be a positive integer", error({"E2E_WORKERS": value}))

    def test_worker_caps_reject_a_non_table(self):
        for settings in ({"gate": {"worker-caps": 4}}, {"gate": 4}):
            with self.subTest(settings=settings):
                self.assertIn("must be a table", gate.worker_caps_error(settings))
                self.assertEqual(gate.worker_caps(settings), {})


class BudgetTests(unittest.TestCase):
    def test_within_budget(self):
        report = gate.budget_report(
            {"a": 5, "b": 9}, {"x": ["a", "b"]}, {"x": 14}, 14, gate.BudgetLimit(30, "full")
        )
        self.assertEqual(report[1].split(), ["b", "9", "s"])
        self.assertIn("within the 30 minute full budget", report[-1])

    def test_over_budget_warns_with_the_slowest_lane(self):
        timings = {"rust-tests": 900, "rust-clippy": 120, "web-build": 60}
        lanes = {"backend": ["rust-clippy", "rust-tests"], "web": ["web-build"]}
        report = gate.budget_report(
            timings, lanes, {"backend": 1020, "web": 60}, 1020, gate.BudgetLimit(15, "affected")
        )
        self.assertIn(
            "gate: warning: 1020 s is over the 15 minute affected budget by 120 s", report
        )
        self.assertIn(
            "gate: warning: lane backend set the wall time: rust-tests 900 s, rust-clippy 120 s",
            report,
        )

    def test_queue_time_is_listed_apart_from_run_time(self):
        report = gate.queue_report({"a": 6, "b": 0, "c": 9})
        self.assertEqual(report[0], "gate: queue time before steps ran, 15 s in all")
        self.assertEqual(
            [line.split() for line in report[1:]],
            [["c", "9", "s", "queued"], ["a", "6", "s", "queued"]],
        )
        self.assertEqual(gate.queue_report({"a": 0}), [])

    def test_budget_defaults(self):
        self.assertEqual(gate.budget_minutes({}, "full"), 10)
        self.assertEqual(gate.budget_minutes({}, "affected"), 5)
        self.assertEqual(
            gate.budget_minutes({"quality": {"gate_budget_minutes": {"full": 40}}}, "full"), 40
        )


class WeightedShareTests(unittest.TestCase):
    def runner(self, history, cores=24):
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(directory, ignore_errors=True))
        if history is not None:
            (directory / "step-seconds.txt").write_text(history)
        planned = gate.plan(STEPS, gate.Selection(True, []))
        budget = gate.CoreBudget(cores, None, 1024, gate.EmulatorReserve(2))
        context = gate.RunContext([], directory, {})
        return gate.Runner(planned, context, budget=budget)

    def test_no_timings_keep_the_even_share(self):
        runner = self.runner(None)
        lanes = len(runner.open_lanes)
        self.assertEqual(
            runner.step_share(next(i.step for i in runner.planned if i.step.name == "playwright")),
            24 // lanes,
        )

    def test_long_pole_gets_the_bigger_share(self):
        runner = self.runner("playwright 1500\nweb-build 100\nrust-tests 200\nmobile-unit 200\n")
        by_name = {item.step.name: item.step for item in runner.planned}
        even = 24 // len(runner.open_lanes)
        self.assertGreater(runner.step_share(by_name["playwright"]), even)
        self.assertEqual(runner.step_share(by_name["web-build"]), even)

    def test_share_never_exceeds_free_cores(self):
        runner = self.runner("playwright 1500\nweb-build 1\n")
        runner.budget.acquire(20)
        even = 24 // len(runner.open_lanes)
        by_name = {item.step.name: item.step for item in runner.planned}
        self.assertEqual(runner.step_share(by_name["playwright"]), even)

    def test_share_never_exceeds_the_budget(self):
        runner = self.runner("playwright 1500\n", cores=3)
        by_name = {item.step.name: item.step for item in runner.planned}
        self.assertLessEqual(runner.step_share(by_name["playwright"]), 3)

    def test_history_survives_partial_and_failed_runs(self):
        runner = self.runner("playwright 1500\n")
        runner.history_file.write_text("playwright 1500\nweb-build 100\n")
        runner = gate.Runner(
            runner.planned,
            gate.RunContext([], runner.log_directory, {}),
            budget=runner.budget,
        )
        runner.done["rust-fmt"] = threading.Event()
        runner.record("rust-fmt", 7, "passed")
        runner.record("playwright", 9, "failed with exit 1")
        saved = gate.read_expected_seconds(runner.history_file)
        self.assertEqual(saved, {"playwright": 1500, "web-build": 100, "rust-fmt": 7})
        self.assertEqual(
            sorted(p.name for p in runner.log_directory.iterdir() if p.name.endswith(".tmp")), []
        )

    def test_malformed_and_stale_lines_are_ignored(self):
        text = "playwright abc\nplaywright -5\ngone 900\nlane:web 50\ntotal 99\n\nweb-build\nweb-unit 0\n"
        runner = self.runner(text)
        self.assertEqual(runner.expected, {})
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(directory, ignore_errors=True))
        (directory / "timings.txt").write_bytes(b"\xff\xfe")
        self.assertEqual(gate.read_expected_seconds(directory / "timings.txt", {"a"}), {})
        self.assertEqual(gate.read_expected_seconds(directory / "missing.txt", {"a"}), {})


class CoreBudgetTests(unittest.TestCase):
    def test_heavy_steps_never_hold_more_than_the_budget(self):
        budget = gate.CoreBudget(4, None, 1024, gate.EmulatorReserve(2))
        self.assertEqual(budget.acquire(3), 3)
        self.assertEqual(budget.acquire(3), 1)
        released = threading.Timer(0.1, budget.release, args=(3,))
        released.start()
        self.assertEqual(budget.acquire(2), 2)
        released.join()

    def test_a_step_that_left_takes_no_cores_and_counts_no_longer(self):
        with tempfile.TemporaryDirectory() as directory:
            for pool in (None, gate.CorePool(Path(directory), 4)):
                with self.subTest(pool=pool is not None):
                    budget = gate.CoreBudget(4, None, 1024, gate.EmulatorReserve(1), pool)
                    self.assertEqual(budget.acquire(2), 2)
                    left = threading.Event()
                    granted = []
                    priority = gate.Priority(9, 0, left.is_set)
                    waiter = threading.Thread(
                        target=lambda p=priority, b=budget, g=granted: g.append(
                            b.acquire(4, 4, priority=p)
                        )
                    )
                    waiter.start()
                    waiter.join(0.1)
                    self.assertEqual(granted, [])
                    left.set()
                    budget.wake()
                    waiter.join(5)
                    self.assertEqual(granted, [0])
                    self.assertEqual(budget.acquire(4), 2)

    def test_emulator_steps_wait_for_their_reserve(self):
        budget = gate.CoreBudget(6, None, 1024, gate.EmulatorReserve(4))
        self.assertEqual(budget.acquire(3), 3)
        granted = []
        waiter = threading.Thread(target=lambda: granted.append(budget.acquire(4, 4)))
        waiter.start()
        waiter.join(0.1)
        self.assertEqual(granted, [])
        budget.release(3)
        waiter.join(1)
        self.assertEqual(granted, [4])

    def test_reserve_and_requests_stay_within_the_budget(self):
        budget = gate.CoreBudget(2, None, 1024, gate.EmulatorReserve(8))
        self.assertEqual(budget.emulator_cores, 2)
        self.assertEqual(budget.acquire(9, 9), 2)

    def test_reserve_holds_cores_back_from_other_steps(self):
        budget = gate.CoreBudget(10, None, 1024, gate.EmulatorReserve(4))
        budget.reserve(4)
        self.assertEqual(budget.acquire(10), 6)
        granted = []
        other = threading.Thread(target=lambda: granted.append(budget.acquire(2)))
        other.start()
        other.join(0.1)
        self.assertEqual(granted, [])
        self.assertEqual(budget.acquire(8, 4, holds=gate.Holds.NONE), 4)
        budget.reserve(0)
        budget.release(4)
        other.join(1)
        self.assertEqual(granted, [2])

    def test_reserve_leaves_one_core_for_other_steps(self):
        budget = gate.CoreBudget(4, None, 1024, gate.EmulatorReserve(4))
        budget.reserve(4)
        self.assertEqual(budget.acquire(4), 1)

    def test_emulator_steps_come_from_the_settings(self):
        self.assertEqual(gate.emulator_steps({}, {}), frozenset({"android-boot", "android-e2e"}))
        configured = {"quality": {"emulator_steps": ["native-android"], "emulator_cores": 8}}
        self.assertEqual(
            gate.emulator_steps(configured, {}), {"android-boot", "android-e2e", "native-android"}
        )
        broker = {"BAUKIT_QA_DEVICE_BROKER": "https://pruefstand.example"}
        self.assertEqual(gate.emulator_steps(configured, broker), frozenset())
        self.assertEqual(gate.emulator_cores(configured, {}), 8)
        self.assertEqual(gate.emulator_cores(configured, {"BAUKIT_GATE_EMULATOR_CORES": "5"}), 5)

    def test_emulator_cores_follow_the_emulator_count(self):
        self.assertEqual(gate.emulator_cores({}, {}), 4)
        self.assertEqual(gate.emulator_cores({"quality": {"android_emulators": 3}}, {}), 6)
        self.assertEqual(gate.emulator_cores({}, {"BAUKIT_QA_ANDROID_EMULATORS": "1"}), 2)
        self.assertEqual(gate.emulator_cores({}, {"BAUKIT_GATE_EMULATOR_CORES": "5"}), 5)

    def test_light_lanes_and_steps_take_no_share(self):
        planned = gate.plan(STEPS, gate.Selection(True, []))
        light = frozenset({"images", "web-unit"})
        self.assertEqual(gate.heavy_lanes(planned, light), ["backend", "web", "mobile"])
        self.assertEqual(
            gate.heavy_lanes(planned, frozenset({"images", "mobile"})), ["backend", "web"]
        )
        self.assertEqual(gate.unknown_light(frozenset({"images", "nope"}), STEPS), ["nope"])


class LongestFirstTests(unittest.TestCase):
    def test_a_freed_core_goes_to_the_longest_waiting_step(self):
        budget = gate.CoreBudget(2, None, 1024, gate.EmulatorReserve(1))
        self.assertEqual(budget.acquire(2), 2)
        granted = []

        def wait(name, seconds):
            budget.acquire(1, priority=gate.Priority(seconds, 0))
            granted.append(name)

        short = threading.Thread(target=wait, args=("short", 10))
        short.start()
        time.sleep(0.05)
        long = threading.Thread(target=wait, args=("long", 900))
        long.start()
        time.sleep(0.05)
        budget.release(1)
        long.join(1)
        short.join(0.1)
        self.assertEqual(granted, ["long"])
        budget.release(1)
        short.join(1)
        self.assertEqual(granted, ["long", "short"])

    def test_a_short_step_fills_cores_a_long_minimum_cannot_use(self):
        budget = gate.CoreBudget(4, None, 1024, gate.EmulatorReserve(1))
        self.assertEqual(budget.acquire(3), 3)
        granted = []
        long = threading.Thread(
            target=lambda: granted.append(
                ("long", budget.acquire(4, 4, priority=gate.Priority(900, 0)))
            )
        )
        long.start()
        time.sleep(0.05)
        self.assertEqual(budget.acquire(1, priority=gate.Priority(5, 1)), 1)
        budget.release(4)
        long.join(1)
        self.assertEqual(granted, [("long", 4)])

    def test_a_big_step_behind_a_stream_of_small_ones_starts_after_the_bound(self):
        budget = gate.CoreBudget(4, None, 1024, gate.EmulatorReserve(4))
        now = [0.0]
        budget.order = gate.StartOrder(lambda: now[0])
        for _ in range(4):
            self.assertEqual(budget.acquire(1), 1)
        granted = []

        def wait(name, want, minimum, seconds):
            granted.append(
                (name, budget.acquire(want, minimum, priority=gate.Priority(seconds, 0)))
            )

        def start(*arguments):
            thread = threading.Thread(target=wait, args=arguments, daemon=True)
            thread.start()
            time.sleep(0.05)
            return thread

        big = start("big", 4, 4, 900)
        first = start("small", 1, 1, 10)
        budget.release(1)
        first.join(1)
        self.assertEqual(granted, [("small", 1)])
        now[0] = gate_sched.STARVATION_SECONDS
        second = start("small", 1, 1, 10)
        budget.release(1)
        second.join(0.2)
        self.assertEqual(granted, [("small", 1)])
        budget.release(3)
        big.join(1)
        self.assertEqual(granted, [("small", 1), ("big", 4)])
        budget.release(4)
        second.join(1)
        self.assertEqual(granted, [("small", 1), ("big", 4), ("small", 1)])

    def runner(self, history, shared=None):
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(directory, ignore_errors=True))
        if history is not None:
            (directory / "step-seconds.txt").write_text(history)
        planned = gate.plan(STEPS, gate.Selection(True, []))
        budget = gate.CoreBudget(24, None, 1024, gate.EmulatorReserve(2))
        context = gate.RunContext([], directory, {}, shared_history=shared)
        return gate.Runner(planned, context, budget=budget)

    def test_a_fresh_worktree_reads_the_shared_history(self):
        shared = Path(tempfile.mkdtemp()) / "repo" / "step-seconds.txt"
        self.addCleanup(
            lambda: __import__("shutil").rmtree(shared.parent.parent, ignore_errors=True)
        )
        first = self.runner("rust-tests 5\nplaywright 7\n", shared)
        first.record("rust-tests", 900, "passed")
        self.assertEqual(shared.read_text(), "rust-tests 5 900\n")
        shared.write_text("rust-tests 100 300 200\n")
        fresh = self.runner(None, shared)
        self.assertEqual(fresh.expected, {"rust-tests": 200})
        mixed = self.runner("rust-tests 5\nplaywright 7\n", shared)
        self.assertEqual(mixed.expected, {"rust-tests": 200, "playwright": 7})
        mixed.record("rust-tests", 400, "passed")
        self.assertEqual(shared.read_text(), "rust-tests 100 300 200 400\n")
        self.assertEqual(
            gate.read_expected_seconds(mixed.history_file), {"rust-tests": 250, "playwright": 7}
        )

    def test_without_a_shared_history_the_local_file_decides(self):
        blocked = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(blocked, ignore_errors=True))
        (blocked / "file").write_text("")
        runner = self.runner("rust-tests 50\n", blocked / "file" / "step-seconds.txt")
        self.assertEqual(runner.expected, {"rust-tests": 50})
        runner.record("rust-tests", 70, "passed")
        self.assertEqual(gate.read_expected_seconds(runner.history_file), {"rust-tests": 60})
        self.assertEqual(self.runner("rust-tests 50\n").expected, {"rust-tests": 50})

    def test_lanes_start_longest_first_and_in_lane_order_without_history(self):
        runner = self.runner(None)
        lanes = [lane for lane, _ in runner.lanes_longest_first()]
        self.assertEqual(lanes, ["fast", "backend", "images", "web", "mobile"])
        runner = self.runner("android-e2e 50 60 2000\nrust-tests 900\nplaywright 40\n")
        lanes = [lane for lane, _ in runner.lanes_longest_first()]
        self.assertEqual(lanes, ["backend", "mobile", "web", "fast", "images"])

    def test_priority_is_the_median_of_the_recorded_runs(self):
        runner = self.runner("rust-tests 100 300 200\n")
        by_name = {item.step.name: item.step for item in runner.planned}
        self.assertEqual(runner.priority(by_name["rust-tests"]), gate.Priority(200, 1))
        self.assertEqual(runner.priority(by_name["web-build"]), gate.Priority(0, 3))

    def test_priority_counts_the_steps_left_in_the_lane(self):
        runner = self.runner("web-build 10\nplaywright 500\nrust-tests 300\n")
        by_name = {item.step.name: item.step for item in runner.planned}
        self.assertEqual(runner.priority(by_name["web-build"]), gate.Priority(510, 3))
        self.assertEqual(runner.priority(by_name["web-unit"]), gate.Priority(0, 3))
        self.assertEqual(runner.priority(by_name["rust-tests"]), gate.Priority(300, 1))


class StepCostTests(unittest.TestCase):
    def runner(self, costs, admission=None):
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(directory, ignore_errors=True))
        planned = gate.plan(STEPS, gate.Selection(True, []))
        budget = gate.CoreBudget(24, None, 1024, gate.EmulatorReserve(8))
        context = gate.RunContext([], directory, {}, costs=costs)
        sharing = gate.HostSharing(admission=admission)
        return gate.Runner(planned, context, budget=budget, sharing=sharing)

    def test_cost_cores_come_on_top_of_the_workers(self):
        runner = self.runner({"images": gate.StepCost(cores=6)})
        images = next(i.step for i in runner.planned if i.step.name == "images")
        share = runner.budget.share(len(runner.open_lanes))
        cores, drawn = runner.cores_for(images)
        self.assertTrue(drawn)
        self.assertEqual(cores, share + 6)
        self.assertEqual(runner.workers(images, cores), share)
        self.assertEqual(runner.budget.available(), 24 - share - 6)

    def test_cost_cores_are_charged_as_debt_once_the_share_fits(self):
        budget = gate.CoreBudget(4, None, 1024, gate.EmulatorReserve(1))
        self.assertEqual(budget.acquire(3), 3)
        self.assertEqual(budget.acquire(1, debt=6), 7)
        self.assertEqual(budget.available(), -6)
        granted = []
        other = threading.Thread(target=lambda: granted.append(budget.acquire(1)), daemon=True)
        other.start()
        other.join(0.1)
        self.assertEqual(granted, [])
        budget.release(3)
        other.join(0.1)
        self.assertEqual(granted, [])
        budget.release(7, 6)
        other.join(1)
        self.assertEqual(granted, [1])

    def test_pool_debt_holds_back_this_gates_later_steps(self):
        with tempfile.TemporaryDirectory() as directory:
            pool = gate.CorePool(Path(directory), 4)
            budget = gate.CoreBudget(4, None, 1024, gate.EmulatorReserve(1), pool)
            self.assertEqual(budget.acquire(2, debt=3), 5)
            self.assertEqual(budget.available(), -1)
            granted = []
            other = threading.Thread(target=lambda: granted.append(budget.acquire(1)), daemon=True)
            other.start()
            other.join(0.5)
            self.assertEqual(granted, [])
            budget.release(5, 3)
            other.join(3)
            self.assertEqual(granted, [1])
            budget.release(1)
            self.assertEqual(pool.available(), 4)

    def test_a_step_from_the_pool_gets_only_what_the_debt_leaves(self):
        with tempfile.TemporaryDirectory() as directory:
            pool = gate.CorePool(Path(directory), 6)
            budget = gate.CoreBudget(6, None, 1024, gate.EmulatorReserve(1), pool)
            self.assertEqual(budget.acquire(1, debt=3), 4)
            self.assertEqual(budget.acquire(4), 2)
            self.assertEqual(budget.available(), 0)

    def test_cost_cores_raise_an_emulator_steps_reserve(self):
        runner = self.runner({"android-e2e": gate.StepCost(cores=4)})
        runner.budget.acquire(10)
        android = next(i.step for i in runner.planned if i.step.name == "android-e2e")
        cores, _ = runner.cores_for(android)
        self.assertEqual(cores, 12)
        self.assertEqual(runner.workers(android, cores), 8)

    def test_steps_without_costs_keep_their_share(self):
        runner = self.runner({})
        images = next(i.step for i in runner.planned if i.step.name == "images")
        cores, _ = runner.cores_for(images)
        self.assertEqual(cores, runner.budget.share(len(runner.open_lanes)))
        self.assertEqual(runner.workers(images, cores), cores)

    def test_admission_counts_the_memory_of_costed_steps(self):
        admission = unittest.mock.Mock()
        admission.admit.return_value = gate_admission.Admitted(0.0)
        runner = self.runner(
            {"images": gate.StepCost(memory_gb=2), "playwright": gate.StepCost(memory_gb=3)},
            admission,
        )
        by_name = {item.step.name: item.step for item in runner.planned}
        runner.admit("images", by_name["images"])
        self.assertEqual(admission.admit.call_args.args[1], 2 * GIB_KIB)
        runner.memory_running["playwright"] = (3 * GIB_KIB, time.monotonic())
        runner.admit("web", by_name["web-unit"])
        self.assertEqual(admission.admit.call_args.args[1], 3 * GIB_KIB)
        runner.admit("images", by_name["images"])
        self.assertEqual(admission.admit.call_args.args[1], 5 * GIB_KIB)
        ramped = time.monotonic() - gate_sched.MEMORY_RAMP_SECONDS
        runner.memory_running["playwright"] = (3 * GIB_KIB, ramped)
        runner.admit("images", by_name["images"])
        self.assertEqual(admission.admit.call_args.args[1], 2 * GIB_KIB)


class EmulatorReserveTests(unittest.TestCase):
    def runner(self):
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(directory, ignore_errors=True))
        planned = gate.plan(STEPS, gate.Selection(True, []))
        budget = gate.CoreBudget(24, None, 1024, gate.EmulatorReserve(8))
        return gate.Runner(planned, gate.RunContext([], directory, {}), budget=budget)

    def test_no_reserve_before_the_dependencies_pass(self):
        runner = self.runner()
        self.assertEqual(runner.budget.reserved, 0)

    def test_reserve_starts_when_the_dependencies_pass(self):
        runner = self.runner()
        runner.record("mobile-unit", 5, "passed")
        self.assertEqual(runner.budget.reserved, 8)
        self.assertEqual(runner.budget.acquire(24), 16)

    def test_failed_dependency_keeps_no_reserve(self):
        runner = self.runner()
        runner.record("mobile-unit", 5, "failed with exit 1")
        self.assertEqual(runner.budget.reserved, 0)

    def test_reserve_ends_once_the_emulator_step_holds_its_cores(self):
        runner = self.runner()
        runner.record("mobile-unit", 5, "passed")
        android = next(i.step for i in runner.planned if i.step.name == "android-e2e")
        cores, drawn = runner.cores_for(android)
        self.assertTrue(drawn)
        self.assertGreaterEqual(cores, 8)
        self.assertEqual(runner.budget.reserved, 0)
        runner.release_cores(android, cores)
        runner.record("android-e2e", 9, "passed")
        self.assertEqual(runner.budget.reserved, 0)
        self.assertEqual(runner.budget.available(), 24)


class EarlyHoldTests(unittest.TestCase):
    """STEPS runs android-e2e after mobile-unit, and rust-tests after rust-clippy."""

    def runner(self, history, *, light=(), minimums=None, pool_directory=None):
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, directory, ignore_errors=True)
        (directory / "step-seconds.txt").write_text(history)
        planned = gate.plan(STEPS, gate.Selection(True, []))
        pool = gate.CorePool(pool_directory, 24) if pool_directory else None
        budget = gate.CoreBudget(24, None, 1024, gate.EmulatorReserve(8), pool)
        budget.require_minimums(minimums or {})
        context = gate.RunContext([], directory, {})
        return gate.Runner(planned, context, budget=budget, light=frozenset(light))

    def cores(self, runner, name):
        step = next(item.step for item in runner.planned if item.step.name == name)
        return runner.cores_for(step)[0]

    def drain(self, runner):
        """Take every core that a long step gets."""
        return runner.budget.acquire(24)

    def ask(self, runner, name):
        granted = []
        thread = threading.Thread(target=lambda: granted.append(self.cores(runner, name)))
        thread.daemon = True
        thread.start()
        thread.join(0.3)
        return thread, granted

    def test_a_planned_emulator_step_keeps_its_cores_from_a_long_step_that_asks_first(self):
        runner = self.runner("mobile-unit 12\nrust-tests 1500\nandroid-e2e 400\n")
        self.assertEqual(self.cores(runner, "rust-tests") + self.drain(runner), 16)
        runner.budget.release(self.cores(runner, "mobile-unit"))
        runner.record("mobile-unit", 12, "passed")
        self.assertEqual(self.cores(runner, "android-e2e"), 8)
        self.assertEqual(runner.budget.reserved, 0)

    def test_the_shared_pool_keeps_them_too(self):
        with tempfile.TemporaryDirectory() as directory:
            history = "mobile-unit 12\nrust-tests 1500\nandroid-e2e 400\n"
            runner = self.runner(history, pool_directory=Path(directory))
            self.assertEqual(self.cores(runner, "rust-tests") + self.drain(runner), 16)
            runner.budget.release(self.cores(runner, "mobile-unit"))
            runner.record("mobile-unit", 12, "passed")
            self.assertEqual(self.cores(runner, "android-e2e"), 8)
            runner.budget.release(24)

    def test_a_long_step_waits_while_a_short_one_borrows_the_held_cores(self):
        runner = self.runner("mobile-unit 12\nrust-tests 1500\nimages 30\nplaywright 900\n")
        self.assertEqual(self.drain(runner), 16)
        long, granted = self.ask(runner, "playwright")
        self.assertEqual(granted, [])
        self.assertGreaterEqual(self.cores(runner, "images"), 1)
        runner.budget.release(24)
        long.join(2)
        self.assertEqual(len(granted), 1)

    def test_nobody_borrows_once_the_emulator_step_asked_for_its_cores(self):
        runner = self.runner("mobile-unit 12\nrust-tests 1500\nimages 30\n")
        self.assertEqual(runner.budget.acquire(20, holds=gate.Holds.NONE), 20)
        runner.record("mobile-unit", 12, "passed")
        android, started = self.ask(runner, "android-e2e")
        short, borrowed = self.ask(runner, "images")
        self.assertEqual((started, borrowed), ([], []))
        runner.budget.release(4)
        android.join(2)
        self.assertEqual((started, borrowed), ([8], []))
        runner.budget.release(8)
        short.join(2)
        self.assertEqual(len(borrowed), 1)

    def test_a_starved_long_step_does_not_keep_the_emulators_from_their_cores(self):
        runner = self.runner("mobile-unit 12\nrust-tests 1500\nandroid-e2e 400\n")
        now = [0.0]
        runner.budget.order = gate.StartOrder(lambda: now[0])
        self.assertEqual(runner.budget.acquire(16), 16)
        long, granted = self.ask(runner, "rust-tests")
        now[0] = gate_sched.STARVATION_SECONDS
        runner.record("mobile-unit", 12, "passed")
        android, started = self.ask(runner, "android-e2e")
        self.assertEqual((started, granted), ([8], []))
        android.join(1)
        runner.budget.release(16)
        long.join(2)
        self.assertEqual(len(granted), 1)

    def test_no_cores_are_held_behind_a_long_or_an_unknown_step(self):
        for history in ("mobile-unit 900\n", "rust-tests 1500\n"):
            with self.subTest(history=history):
                self.assertEqual(self.runner(history).budget.reserved, 0)
        unknown_but_light = self.runner("rust-tests 1500\n", light=["mobile-unit"])
        self.assertEqual(unknown_but_light.budget.reserved, 8)

    def test_a_failed_dependency_ends_the_early_hold(self):
        runner = self.runner("mobile-unit 12\n")
        self.assertEqual(runner.budget.reserved, 8)
        runner.record("mobile-unit", 5, "failed with exit 1")
        self.assertEqual(runner.budget.reserved, 0)

    def test_a_step_with_a_minimum_gets_its_cores_the_same_way(self):
        history = "rust-clippy 20\nrust-tests 240\nplaywright 900\nmobile-unit 600\n"
        runner = self.runner(history, minimums={"rust-tests": 4})
        self.assertEqual(runner.budget.held_for_minimums, 4)
        self.assertEqual(self.drain(runner), 20)
        runner.budget.release(self.cores(runner, "rust-clippy"))
        runner.record("rust-clippy", 20, "passed")
        self.assertEqual(self.cores(runner, "rust-tests"), 4)
        self.assertEqual(runner.budget.held_for_minimums, 0)


def minimum_budget(budget, minimums):
    budget.require_minimums(minimums or {})
    return budget


class MinimumCoresTests(unittest.TestCase):
    def runner(self, minimums, cores=12):
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(directory, ignore_errors=True))
        planned = gate.plan(STEPS, gate.Selection(True, []))
        budget = minimum_budget(
            gate.CoreBudget(cores, None, 1024, gate.EmulatorReserve(2)), minimums
        )
        return gate.Runner(planned, gate.RunContext([], directory, {}), budget=budget)

    def step(self, runner, name):
        return next(item.step for item in runner.planned if item.step.name == name)

    def test_without_the_key_nothing_is_held(self):
        runner = self.runner(None)
        self.assertEqual(runner.budget.minimums, {})
        self.assertEqual(runner.budget.held_for_minimums, 0)
        runner.record("rust-clippy", 5, "passed")
        self.assertEqual(runner.budget.held_for_minimums, 0)
        self.assertEqual(runner.budget.acquire(12), 12)

    def test_minimum_is_clamped_to_the_budget(self):
        budget = minimum_budget(
            gate.CoreBudget(4, None, 1024, gate.EmulatorReserve(2)), {"fuzz": 9}
        )
        self.assertEqual(budget.minimums, {"fuzz": 4})
        self.assertEqual(budget.acquire(9, 9, holds=gate.Holds.RESERVE), 4)

    def test_hold_starts_when_the_step_is_ready(self):
        runner = self.runner({"rust-tests": 6})
        self.assertEqual(runner.budget.held_for_minimums, 0)
        runner.record("rust-clippy", 5, "passed")
        self.assertEqual(runner.budget.held_for_minimums, 6)
        self.assertEqual(runner.budget.acquire(12), 6)

    def test_failed_dependency_holds_nothing(self):
        runner = self.runner({"rust-tests": 6})
        runner.record("rust-clippy", 5, "failed with exit 1")
        self.assertEqual(runner.budget.held_for_minimums, 0)

    def test_the_step_gets_its_minimum_and_the_hold_ends(self):
        runner = self.runner({"mobile-unit": 6})
        self.assertEqual(runner.budget.held_for_minimums, 6)
        cores, drawn = runner.cores_for(self.step(runner, "mobile-unit"))
        self.assertTrue(drawn)
        self.assertGreaterEqual(cores, 6)
        self.assertEqual(runner.budget.held_for_minimums, 0)
        runner.release_cores(self.step(runner, "mobile-unit"), cores)
        self.assertEqual(runner.budget.available(), 12)

    def test_the_step_waits_for_its_minimum_while_others_progress(self):
        budget = minimum_budget(
            gate.CoreBudget(10, None, 1024, gate.EmulatorReserve(2)), {"fuzz": 6}
        )
        budget.hold_for_minimums(6)
        self.assertEqual(budget.acquire(3), 3)
        self.assertEqual(budget.acquire(10), 1)
        other = []
        blocked = threading.Thread(target=lambda: other.append(budget.acquire(1)))
        blocked.start()
        blocked.join(0.1)
        self.assertEqual(other, [])
        self.assertEqual(budget.acquire(8, 6, holds=gate.Holds.RESERVE), 6)
        budget.hold_for_minimums(0)
        budget.release(3)
        blocked.join(1)
        self.assertEqual(other, [1])

    def test_a_late_minimum_step_waits_for_released_cores(self):
        budget = minimum_budget(
            gate.CoreBudget(8, None, 1024, gate.EmulatorReserve(2)), {"fuzz": 6}
        )
        self.assertEqual(budget.acquire(5), 5)
        budget.hold_for_minimums(6)
        granted = []
        waiter = threading.Thread(
            target=lambda: granted.append(budget.acquire(6, 6, holds=gate.Holds.RESERVE))
        )
        waiter.start()
        waiter.join(0.1)
        self.assertEqual(granted, [])
        budget.release(5)
        waiter.join(1)
        self.assertEqual(granted, [6])

    def test_hold_leaves_one_core_for_other_steps(self):
        budget = minimum_budget(
            gate.CoreBudget(4, None, 1024, gate.EmulatorReserve(2)), {"fuzz": 4}
        )
        budget.hold_for_minimums(4)
        self.assertEqual(budget.acquire(4), 1)

    def test_two_minimum_steps_never_wait_on_each_other(self):
        runner = self.runner({"mobile-unit": 6, "rust-clippy": 6}, cores=8)
        self.assertEqual(runner.budget.held_for_minimums, 12)
        first = runner.cores_for(self.step(runner, "mobile-unit"))[0]
        self.assertEqual(first, 6)
        runner.release_cores(self.step(runner, "mobile-unit"), first)
        self.assertEqual(runner.cores_for(self.step(runner, "rust-clippy"))[0], 6)
        self.assertEqual(runner.budget.held_for_minimums, 0)

    def test_the_emulator_reserve_still_applies_to_minimum_steps(self):
        budget = minimum_budget(
            gate.CoreBudget(10, None, 1024, gate.EmulatorReserve(4)), {"fuzz": 6}
        )
        budget.reserve(4)
        budget.hold_for_minimums(6)
        self.assertEqual(budget.acquire(10, 6, holds=gate.Holds.RESERVE), 6)
        self.assertEqual(budget.acquire(4, 4, holds=gate.Holds.NONE), 4)

    def test_pool_slots_stay_free_for_a_waiting_minimum(self):
        with tempfile.TemporaryDirectory() as directory:
            pool = gate.CorePool(Path(directory), 8)
            budget = minimum_budget(
                gate.CoreBudget(8, None, 1024, gate.EmulatorReserve(2), pool), {"fuzz": 6}
            )
            budget.hold_for_minimums(6)
            self.assertEqual(budget.acquire(8), 2)
            granted = []
            other = threading.Thread(target=lambda: granted.append(budget.acquire(1)), daemon=True)
            other.start()
            other.join(0.5)
            self.assertEqual(granted, [])
            self.assertEqual(budget.acquire(8, 6, holds=gate.Holds.RESERVE), 6)
            budget.hold_for_minimums(0)
            budget.release(2)
            other.join(3)
            self.assertEqual(granted, [1])
            budget.release(7)
            self.assertEqual(pool.available(), 8)

    def test_settings_are_read_and_checked(self):
        self.assertEqual(gate.min_cores({}), {})
        self.assertEqual(
            gate.min_cores({"quality": {"min_cores": {"rust-tests": 6}}}), {"rust-tests": 6}
        )

        def error(value):
            return gate.min_cores_error({"quality": {"min_cores": value}}, STEPS)

        self.assertIsNone(gate.min_cores_error({}, STEPS))
        self.assertIsNone(error({"rust-tests": 6}))
        self.assertIn("names unknown step gone", error({"gone": 2}))
        self.assertIn("must be a positive integer, got 0", error({"rust-tests": 0}))
        self.assertIn("must be a positive integer, got True", error({"rust-tests": True}))
        self.assertIn("must be a table", error([1]))


class MaxCoresTests(unittest.TestCase):
    def runner(self, maximums, history=None, cores=24):
        if history is None:
            history = "".join(f"{step.name} 1\n" for step in STEPS) + "playwright 1500\n"
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(directory, ignore_errors=True))
        (directory / "step-seconds.txt").write_text(history)
        planned = gate.plan(STEPS, gate.Selection(True, []))
        budget = gate.CoreBudget(cores, None, 1024, gate.EmulatorReserve(2))
        budget.cap_cores(maximums)
        context = gate.RunContext([], directory, {}, costs={"playwright": gate.StepCost(cores=2)})
        return gate.Runner(planned, context, budget=budget)

    def step(self, runner, name):
        return next(item.step for item in runner.planned if item.step.name == name)

    def test_the_grant_never_exceeds_the_cap_plus_the_step_cost(self):
        runner = self.runner({"playwright": 5})
        cores, drawn = runner.cores_for(self.step(runner, "playwright"))
        self.assertTrue(drawn)
        self.assertEqual(cores, 5 + 2)
        self.assertEqual(runner.workers(self.step(runner, "playwright"), cores), 5)
        self.assertEqual(runner.budget.available(), 24 - 7)

    def test_a_browser_step_takes_the_cores_its_workers_use(self):
        for maximums, cores in (({}, 24), ({"playwright": 6}, 8), ({}, 2)):
            with self.subTest(maximums=maximums, cores=cores):
                runner = self.runner(maximums, cores=cores, history="")
                step = self.step(runner, "playwright")
                granted, _ = runner.cores_for(step)
                environment = {}
                gate.worker_environment(environment, runner.workers(step, granted))
                used = 2 * int(environment["E2E_WORKERS"])
                self.assertLessEqual(used, granted - 2)
                self.assertEqual(runner.budget.available(), cores - granted)

    def test_a_browser_step_waits_for_the_cores_of_one_worker(self):
        runner = self.runner({}, cores=8, history="")
        runner.budget.acquire(7)
        started = []
        browser = threading.Thread(
            target=lambda: started.append(runner.cores_for(self.step(runner, "playwright"))[0]),
            daemon=True,
        )
        browser.start()
        browser.join(0.3)
        self.assertEqual(started, [])
        runner.budget.release(1)
        browser.join(5)
        self.assertEqual(started, [2 + 2])

    def test_the_even_share_and_the_emulator_reserve_are_capped_too(self):
        runner = self.runner({"rust-tests": 1, "android-e2e": 3}, history="")
        self.assertEqual(runner.step_share(self.step(runner, "rust-tests")), 1)
        cores, _ = runner.cores_for(self.step(runner, "android-e2e"))
        self.assertLessEqual(cores, 3)

    def test_the_remainder_lets_a_waiting_short_step_start(self):
        uncapped = self.runner({}, cores=8)
        uncapped.cores_for(self.step(uncapped, "playwright"))
        self.assertLessEqual(uncapped.budget.available(), 0)

        capped = self.runner({"playwright": 2}, cores=8)
        capped.cores_for(self.step(capped, "playwright"))
        self.assertEqual(capped.budget.available(), 8 - 2 - 2)
        started = []
        short = threading.Thread(
            target=lambda: started.append(capped.cores_for(self.step(capped, "mobile-unit"))[0]),
            daemon=True,
        )
        short.start()
        short.join(2)
        self.assertEqual(len(started), 1)
        self.assertGreaterEqual(started[0], 1)

    def test_settings_are_read_and_checked(self):
        self.assertEqual(gate.max_cores({}), {})
        self.assertEqual(gate.max_cores({"quality": {"max_cores": {"images": 6}}}), {"images": 6})

        def error(value, minimums=None):
            quality = {"max_cores": value}
            if minimums is not None:
                quality["min_cores"] = minimums
            return gate.max_cores_error({"quality": quality}, STEPS)

        self.assertIsNone(gate.max_cores_error({}, STEPS))
        self.assertIsNone(error({"images": 6}, {"images": 6}))
        self.assertIn("quality.max_cores names unknown step gone", error({"gone": 2}))
        self.assertIn("max_cores.images must be a positive integer, got 0", error({"images": 0}))
        self.assertIn("got True", error({"images": True}))
        self.assertIn("quality.max_cores must be a table", error([1]))
        self.assertIn("images 4 is below its min_cores 6", error({"images": 4}, {"images": 6}))


class DefaultCoreCapTests(unittest.TestCase):
    def caps(self, quality=None, environment=None, **settings):
        settings["quality"] = quality or {}
        caps = gate.core_caps(settings, [step.name for step in STEPS], environment or {})
        return caps.cores, caps.defaults

    def test_a_step_that_waits_for_devices_or_browsers_has_a_default(self):
        cores, defaults = self.caps()
        self.assertEqual(cores["android-e2e"], 8)
        self.assertEqual(defaults, frozenset(cores))
        self.assertNotIn("rust-tests", cores)
        self.assertNotIn("webkit-repeats", cores)

    def test_the_value_of_the_product_wins_and_the_other_defaults_stay(self):
        for wanted in (3, 24):
            with self.subTest(wanted=wanted):
                cores, defaults = self.caps({"max_cores": {"android-e2e": wanted, "images": 6}})
                self.assertEqual((cores["android-e2e"], cores["images"]), (wanted, 6))
                self.assertEqual(defaults & {"android-e2e", "images"}, frozenset())
                self.assertIn("playwright", defaults)

    def test_a_default_is_never_below_what_the_step_needs(self):
        for quality, environment in (
            ({"min_cores": {"android-e2e": 10}}, {}),
            ({"emulator_cores": 10}, {}),
            ({}, {"BAUKIT_GATE_EMULATOR_CORES": "10"}),
            ({"emulator_cores": 2, "android_emulators": 5}, {}),
            ({"emulator_cores": 2}, {"BAUKIT_QA_ANDROID_EMULATORS": "5"}),
        ):
            with self.subTest(quality=quality, environment=environment):
                self.assertEqual(self.caps(quality, environment)[0]["android-e2e"], 10)

    def test_the_default_of_a_browser_step_holds_its_most_browser_workers(self):
        self.assertEqual(self.caps()[0]["playwright"], 8)
        for workers in (2, 12):
            with self.subTest(workers=workers):
                cores, _ = self.caps(gate={"worker-caps": {"E2E_WORKERS": workers}})
                self.assertEqual((cores["playwright"], cores["android-e2e"]), (2 * workers, 8))

    def lone_step(self, settings, directory):
        """The runner of a gate whose only open step is android-e2e, on a pool of 24 cores."""
        pool = {"BAUKIT_GATE_CORE_POOL": str(directory), "BAUKIT_GATE_CORES": "24"}
        planned = gate.plan(STEPS, gate.Selection(True, []))
        planned = [item for item in planned if item.step.name == "android-e2e"]
        plenty_of_memory = unittest.mock.patch.object(gate, "total_memory_mb", return_value=None)
        with plenty_of_memory, unittest.mock.patch.dict(os.environ, pool):
            budget = gate.worker_budget(planned, frozenset(), settings, {}, [])
        return gate.Runner(planned, gate.RunContext([], Path(directory), {}), budget=budget)

    def test_a_long_device_step_alone_leaves_cores_for_a_second_gate(self):
        for maximums, left in (({}, 16), ({"android-e2e": 24}, 0)):
            with self.subTest(maximums=maximums), tempfile.TemporaryDirectory() as directory:
                runner = self.lone_step({"quality": {"max_cores": maximums}}, directory)
                runner.cores_for(runner.planned[0].step)
                second = gate.CoreBudget(
                    24, None, 1024, gate.EmulatorReserve(2), gate.CorePool(Path(directory), 24)
                )
                self.assertEqual(second.available(), left)
                if left:
                    self.assertEqual(second.acquire(1), 1)


class RunIdTests(unittest.TestCase):
    def test_each_run_gets_its_own_id_even_under_an_outer_gate(self):
        selection = gate.Selection(True, [])
        with unittest.mock.patch.dict(os.environ, {"BAUKIT_GATE_RUN_ID": "outer"}):
            first = gate.run_environment("full", None, selection)["BAUKIT_GATE_RUN_ID"]
            second = gate.run_environment("full", None, selection)["BAUKIT_GATE_RUN_ID"]
        self.assertNotIn("outer", (first, second))
        self.assertNotEqual(first, second)


class WaitsForTests(unittest.TestCase):
    def waits(self, settings=None, steps=STEPS):
        return gate.step_waits(steps, gate.waits_for_settings(settings or {}))

    def test_android_e2e_waits_for_the_steps_that_starve_emulators_by_default(self):
        self.assertEqual(self.waits(), {"android-e2e": ("rust-clippy", "rust-tests", "playwright")})

    def test_android_e2e_does_not_wait_for_images_or_light_backend_steps(self):
        steps = gate.parse_steps(
            "rust-clippy backend - always -\n"
            "rust-msrv backend rust-clippy selected -\n"
            "rust-tests backend rust-msrv selected -\n"
            "rust-doctests backend rust-tests selected -\n"
            "fuzz fuzz - selected -\n"
            "kani kani - always -\n"
            "images images - selected -\n"
            "web-build web - selected -\n"
            "playwright web web-build selected -\n"
            "webkit-repeats web playwright selected -\n"
            "android-e2e mobile - selected -\n"
        )
        waited = ("rust-clippy", "rust-tests", "fuzz", "kani", "playwright", "webkit-repeats")
        self.assertEqual(self.waits(steps=steps), {"android-e2e": waited})

    def test_android_boot_waits_like_android_e2e(self):
        steps = gate.parse_steps(
            "rust-clippy backend - always -\n"
            "android-build mobile - selected -\n"
            "android-boot mobile android-build selected -\n"
            "android-e2e mobile android-boot selected -\n"
        )
        self.assertEqual(
            self.waits(steps=steps),
            {"android-boot": ("rust-clippy",), "android-e2e": ("rust-clippy",)},
        )

    def test_settings_replace_a_default_and_add_steps(self):
        settings = {"quality": {"waits_for": {"android-e2e": [], "playwright": ["backend"]}}}
        self.assertEqual(self.waits(settings), {"playwright": ("rust-clippy", "rust-tests")})

    def test_a_step_never_waits_for_its_own_lane(self):
        settings = {"quality": {"waits_for": {"android-e2e": ["mobile", "images"]}}}
        self.assertEqual(self.waits(settings), {"android-e2e": ("images",)})

    def test_affected_runs_wait_only_for_planned_steps(self):
        mobile = gate.plan(STEPS, gate.Selection(False, [], {"mobile"}))
        self.assertEqual(
            self.waits(steps=[item.step for item in mobile]), {"android-e2e": ("rust-clippy",)}
        )
        docs = gate.plan(STEPS, gate.Selection(False, [], set()))
        self.assertEqual(self.waits(steps=[item.step for item in docs]), {})

    def test_unknown_names_fast_steps_and_cycles_are_rejected(self):
        def error(waits_for):
            return gate.waits_for_error(STEPS, {"quality": {"waits_for": waits_for}})

        self.assertIsNone(error({}))
        self.assertIn("names nope, which is no step", error({"nope": ["backend"]}))
        self.assertIn("names rust-fmt, which is no step", error({"rust-fmt": ["backend"]}))
        self.assertIn(
            "quality.waits_for.playwright names unknown lanes or steps: gone",
            error({"playwright": ["backend", "gone"]}),
        )
        self.assertIsNone(error({"rust-tests": ["mobile"], "android-e2e": []}))
        self.assertEqual(
            error({"rust-tests": ["mobile"]}),
            "gate: rust-tests waits for android-e2e, which runs after rust-tests",
        )
        self.assertEqual(
            error({"images": ["playwright"], "web-unit": ["images"]}),
            "gate: images waits for playwright, which runs after images",
        )

    def test_reserve_waits_until_the_waited_steps_finished(self):
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(directory, ignore_errors=True))
        planned = gate.plan(STEPS, gate.Selection(True, []))
        runner = gate.Runner(
            planned,
            gate.RunContext([], directory, {}),
            budget=gate.CoreBudget(24, None, 1024, gate.EmulatorReserve(8)),
            sharing=gate.HostSharing(waits=self.waits()),
        )
        runner.record("mobile-unit", 5, "passed")
        runner.record("rust-clippy", 5, "passed")
        runner.record("images", 5, "failed with exit 1")
        runner.record("rust-tests", 5, "passed")
        self.assertEqual(runner.budget.reserved, 0)
        runner.record("playwright", 5, "failed with exit 1")
        self.assertEqual(runner.budget.reserved, 8)


class BusyLockTests(unittest.TestCase):
    def test_a_step_fails_when_a_short_lock_stays_held(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        planned = gate.plan(STEPS, gate.Selection(True, []))
        budget = gate.CoreBudget(24, None, 1024, gate.EmulatorReserve(2))
        context = gate.RunContext([], Path(directory.name), {})
        runner = gate.Runner(planned, context, budget=budget)
        step = next(step for step in STEPS if step.name == "images")
        busy = gate.LockBusyError("queue.lock is still locked, by pid 7")
        with (
            unittest.mock.patch.object(runner, "run_somewhere", side_effect=busy),
            contextlib.redirect_stdout(io.StringIO()) as output,
        ):
            self.assertFalse(runner.run_step("images", step, Path(directory.name, "log")))
        self.assertEqual(runner.status["images"], "failed without a lock")
        self.assertIn("images failed: queue.lock is still locked, by pid 7", output.getvalue())


TEARDOWN_SCRIPT = """\
if [ "$1" = --list-steps ]; then
  printf '%s\\n' "$STEPS"; exit 0
fi
echo "ran $2" >> "$RAN"
echo "$2 ${BAUKIT_QA_DEVICE_OWNER_PID:-unset}" >> "$RAN.owner"
pause() {
  sleep "$1" &
  echo "$$ $!" >> "$RAN.pids"
  wait "$!"
}
case "$2" in
  android-e2e) pause "${E2E_SECONDS:-0}" ;;
  long) pause "${LONG_SECONDS:-0}" ;;
  middle) pause 2 ;;
  broken) exit 3 ;;
  android-stop) exit "${STOP_STATUS:-0}" ;;
esac
"""


class InterruptDuringStartTests(unittest.TestCase):
    def test_interrupt_between_thread_starts_joins_only_started_threads(self):
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(directory, ignore_errors=True))
        planned = gate.plan(STEPS, gate.Selection(True, []))
        budget = gate.CoreBudget(24, None, 1024, gate.EmulatorReserve(2))
        runner = gate.Runner(planned, gate.RunContext([], directory, {}), budget=budget)
        self.assertGreater(len(runner.lanes()), 1)
        runner.run_lane = lambda _lane, _steps: None
        runner.cancel = lambda _grace: None
        torn_down = []
        runner.tear_down = lambda: torn_down.append(True)
        real_start = threading.Thread.start
        starts = []

        def start_then_interrupt(thread):
            starts.append(thread.name)
            if len(starts) == 2:
                raise KeyboardInterrupt
            real_start(thread)

        with (
            unittest.mock.patch.object(threading.Thread, "start", start_then_interrupt),
            self.assertRaises(KeyboardInterrupt),
        ):
            runner.run()
        self.assertEqual(torn_down, [True])


class LaneEndTests(unittest.TestCase):
    def runner(self, steps=STEPS):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        planned = gate.plan(steps, gate.Selection(True, []))
        budget = gate.CoreBudget(24, None, 1024, gate.EmulatorReserve(2))
        context = gate.RunContext([], Path(directory.name), {})
        return gate.Runner(planned, context, budget=budget)

    def test_a_lane_that_dies_ends_the_gate_and_the_lanes_that_wait_for_its_steps(self):
        steps = gate.parse_steps("install web - selected -\nbuild mobile install selected -\n")
        runner = self.runner(steps)
        run_steps = runner.run_steps

        def die_in_web(lane, *rest):
            if lane == "web":
                raise OSError("no space left")
            return run_steps(lane, *rest)

        runner.run_steps = die_in_web
        with (
            contextlib.redirect_stdout(io.StringIO()) as output,
            self.assertRaisesRegex(gate.LaneDiedError, "the lane web died of OSError"),
        ):
            runner.run()
        self.assertIn("stopping running steps", output.getvalue())
        self.assertEqual(runner.status["build"], gate.INTERRUPTED)

    def test_an_interrupted_run_ends_after_its_lanes_recorded_their_steps(self):
        runner = self.runner()
        waited, recorded = threading.Event(), []
        self.addCleanup(waited.set)

        def record_once_somebody_waits(lane, _steps):
            waited.wait()
            recorded.append(lane)

        runner.run_lane = record_once_somebody_waits
        runner.cancel = lambda _grace: None
        runner.tear_down = lambda: None
        with (
            unittest.mock.patch.object(gate.LaneThreads, "over", side_effect=KeyboardInterrupt),
            unittest.mock.patch.object(gate.time, "sleep", lambda _seconds: waited.set()),
            contextlib.redirect_stdout(io.StringIO()),
            self.assertRaises(KeyboardInterrupt),
        ):
            runner.run()
        self.assertEqual(sorted(recorded), sorted(runner.lanes()))

    def test_after_a_second_signal_a_lane_that_hangs_gets_only_a_moment(self):
        runner = self.runner()
        runner.interrupts.received = 2
        lanes = gate.LaneThreads(runner.run_lane)
        lanes.begun.add("web")
        with (
            unittest.mock.patch.object(gate, "LAST_GRACE_SECONDS", 0),
            unittest.mock.patch.object(gate.time, "sleep", side_effect=AssertionError("waits")),
        ):
            runner.await_lanes(lanes)
        self.assertTrue(lanes.running())


class TeardownTests(unittest.TestCase):
    def gate_process(self, root, steps, environment=None, settings_text="", **options):
        script = root / "steps.sh"
        script.write_text(TEARDOWN_SCRIPT)
        settings = root / "settings.toml"
        settings.write_text(settings_text)
        return subprocess.Popen(
            [
                sys.executable,
                str(SCRIPT),
                "run",
                "--script",
                f"sh {script}",
                "--settings",
                str(settings),
                "--log-dir",
                str(root / "logs"),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            env={
                "PATH": "/usr/bin:/bin",
                "XDG_CACHE_HOME": str(root / "cache"),
                "BAUKIT_GATE_CORES": "4",
                "BAUKIT_GATE_DISK_FLOOR_GB": "0",
                "BAUKIT_GATE_CACHE": "off",
                "BAUKIT_GATE_ADMISSION": "off",
                "STEPS": "\n".join(steps),
                "RAN": str(root / "ran"),
                "BAUKIT_GATE_INTERRUPT_GRACE_SECONDS": "2",
                **(environment or {}),
            },
            cwd=root,
            **options,
        )

    def ran(self, root):
        path = root / "ran"
        return path.read_text().splitlines() if path.exists() else []

    def assert_all_gone(self, pids):
        assert_all_gone(self, pids)

    def pids(self, root):
        path = root / "ran.pids"
        return [int(pid) for pid in path.read_text().split()] if path.exists() else []

    def run_gate(self, steps):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            process = self.gate_process(root, steps)
            output, _ = process.communicate(timeout=60)
            return output, self.ran(root)

    def test_boot_with_e2e_blocked_runs_the_stop_once(self):
        output, ran = self.run_gate(
            [
                "broken fast - always -",
                "android-boot mobile - selected -",
                "android-e2e mobile android-boot,broken selected -",
            ]
        )
        self.assertIn("ran android-boot", ran)
        self.assertNotIn("ran android-e2e", ran)
        self.assertEqual(ran.count("ran android-stop"), 1, output)

    def test_boot_without_e2e_planned_runs_the_stop(self):
        _, ran = self.run_gate(["android-boot mobile - selected -"])
        self.assertEqual(ran, ["ran android-boot", "ran android-stop"])

    def test_the_stop_proves_once_that_the_emulators_of_e2e_are_gone(self):
        for failing in (False, True):
            with self.subTest(failing=failing):
                e2e = "android-e2e mobile android-boot selected -"
                steps = ["android-boot mobile - selected -", e2e]
                if failing:
                    steps = [
                        "android-boot mobile - selected -",
                        "broken mobile android-boot selected -",
                        "android-e2e other android-boot selected -",
                    ]
                _, ran = self.run_gate(steps)
                self.assertIn("ran android-e2e", ran)
                self.assertEqual(ran.count("ran android-stop"), 1)
                self.assertLess(ran.index("ran android-e2e"), ran.index("ran android-stop"))

    def owners(self, root):
        return dict(line.split() for line in (root / "ran.owner").read_text().splitlines())

    def test_the_process_that_outlives_the_gate_owns_the_devices(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            process = self.gate_process(root, ["android-boot mobile - selected -"])
            output, _ = process.communicate(timeout=60)
            owners = self.owners(root)
            self.assertEqual(owners["android-boot"], owners["android-stop"], output)
            self.assertNotIn(owners["android-boot"], ("unset", str(process.pid)))

    def test_the_device_owner_of_an_outer_gate_wins(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            process = self.gate_process(
                root,
                ["android-boot mobile - selected -"],
                {"BAUKIT_QA_DEVICE_OWNER_PID": "4242", "BAUKIT_GATE_ANDROID_HOST_LOCK": "held"},
            )
            output, _ = process.communicate(timeout=60)
            self.assertEqual(
                self.owners(root), {"android-boot": "4242", "android-stop": "4242"}, output
            )

    def run_with_the_emulators_taken(self, root, steps, environment, settings):
        slots = root / "slots"
        slots.mkdir()
        taken = [
            root / "cache/baukit/android-emulators.lock",
            *(slots / f"emulator-browser.slot-{index}.lock" for index in range(2)),
        ]
        taken[0].parent.mkdir(parents=True)
        with contextlib.ExitStack() as held:
            for path in taken:
                file = held.enter_context(path.open("w"))
                fcntl.flock(file, fcntl.LOCK_EX)
            process = self.gate_process(
                root,
                steps,
                {
                    "BAUKIT_HEAVY_SLOT_DIR": str(slots),
                    "BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS": "1",
                    "BAUKIT_GATE_SLOT_WAIT_SECONDS": "1",
                    **environment,
                },
                settings,
            )
            output, _ = process.communicate(timeout=60)
        return output

    def test_a_flow_for_google_makes_a_run_on_apksim_wait_for_the_emulators(self):
        steps = ["android-boot mobile - selected -", "android-e2e mobile android-boot selected -"]
        for body, runs in (("tags: [google-only]\n", False), ("tags: [slow]\n", True)):
            with self.subTest(body), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                flow = root / "mobile/.maestro/sign-in/page.yaml"
                flow.parent.mkdir(parents=True)
                flow.write_text(body)
                tags = root / "mobile/scripts/qa/maestro-tags.py"
                tags.parent.mkdir(parents=True)
                tags.write_text(
                    "import sys\nfrom pathlib import Path\n"
                    "*_, flow, separator, option, tag = sys.argv\n"
                    "sys.exit(0 if tag in Path(flow).read_text() else 1)\n"
                )
                output = self.run_with_the_emulators_taken(
                    root, steps, {"BAUKIT_QA_ANDROID_ENGINE": "apksim"}, ""
                )
                self.assertEqual("ran android-e2e" in self.ran(root), runs, output)

    def test_a_run_on_apksim_needs_no_emulator_lock_or_slot_and_still_stops(self):
        steps = ["android-boot mobile - selected -", "android-e2e mobile android-boot selected -"]
        setting = '[quality]\nandroid_engine = "apksim"\n'
        choices = {
            "setting": ({}, setting),
            "environment": ({"BAUKIT_QA_ANDROID_ENGINE": "apksim"}, ""),
            "beside another emulator step": ({}, f'{setting}emulator_steps = ["smoke"]\n'),
        }
        for name, (environment, settings) in choices.items():
            with self.subTest(name), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                selected = (
                    [*steps, "smoke other android-e2e always -"] if "beside" in name else steps
                )
                output = self.run_with_the_emulators_taken(root, selected, environment, settings)
                ran = self.ran(root)
                self.assertIn("ran android-e2e", ran, output)
                self.assertEqual(ran.count("ran android-stop"), 1, output)

    def test_e2e_without_boot_is_stopped_too(self):
        _, ran = self.run_gate(["android-e2e mobile - selected -"])
        self.assertEqual(ran, ["ran android-e2e", "ran android-stop"])

    def test_a_failed_stop_of_an_inner_gate_fails_it(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            process = self.gate_process(
                root,
                ["android-boot mobile - selected -"],
                {"STOP_STATUS": "5", "BAUKIT_GATE_ANDROID_HOST_LOCK": "held"},
            )
            output, _ = process.communicate(timeout=60)
            self.assertEqual(process.returncode, 1, output)
            self.assertIn("gate: failed lanes: android-stop failed", output)

    def test_boot_with_e2e_cached_runs_the_stop(self):
        step = gate.Step("android-boot", "mobile", (), "selected", frozenset({"android-boot"}))
        cached = gate.Step(
            "android-e2e", "mobile", ("android-boot",), "selected", frozenset({"android-e2e"})
        )
        entry = gate_results.Entry("android-e2e", "key", "0" * 40, 0.0, 1, "log")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            ran = root / "ran"
            command = ["sh", "-c", f'echo "ran $0" >> {ran}']
            context = gate.RunContext(
                command, root, {}, cached=gate.CachedRun(None, {"android-e2e": entry})
            )
            runner = gate.Runner(
                [gate.PlannedStep(step, "full gate"), gate.PlannedStep(cached, "full gate")],
                context,
            )
            self.assertEqual(runner.run(), [])
            self.assertEqual(ran.read_text().splitlines(), ["ran android-boot", "ran android-stop"])

    def test_sigterm_ends_running_steps_and_stops_the_emulators_once(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            process = self.gate_process(
                root,
                [
                    "android-boot mobile - selected -",
                    "android-e2e mobile android-boot selected -",
                    "long other - selected -",
                    "after other long selected -",
                ],
                {"E2E_SECONDS": "60", "LONG_SECONDS": "60", "BAUKIT_GATE_EMULATOR_CORES": "1"},
            )
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline and len(self.pids(root)) < 4:
                time.sleep(0.05)
            self.assertEqual(len(self.pids(root)), 4, self.ran(root))
            signalled = time.monotonic()
            process.send_signal(signal.SIGTERM)
            output, _ = process.communicate(timeout=60)
            self.assertLess(time.monotonic() - signalled, 15, output)
            self.assertEqual(process.returncode, gate.INTERRUPTED_EXIT, output)
            self.assertIn("gate: interrupted", output)
            ran = self.ran(root)
            self.assertEqual(ran.count("ran android-stop"), 1, output)
            self.assertNotIn("ran after", ran)
            self.assert_all_gone(self.pids(root))

    def test_sigterm_while_e2e_waits_stops_once_and_never_starts_e2e(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            process = self.gate_process(
                root,
                [
                    "android-boot mobile - selected -",
                    "android-e2e mobile android-boot selected -",
                    "long other - selected -",
                ],
                {"LONG_SECONDS": "60", "BAUKIT_GATE_EMULATOR_CORES": "1"},
                '[quality.waits_for]\nandroid-e2e = ["long"]\n',
            )
            lines = []
            for line in process.stdout:
                lines.append(line)
                if "android-e2e waits for long" in line:
                    break
            self.assertIn("android-e2e waits for long", "".join(lines))
            signalled = time.monotonic()
            process.send_signal(signal.SIGTERM)
            rest, _ = process.communicate(timeout=60)
            output = "".join(lines) + rest
            self.assertLess(time.monotonic() - signalled, 15, output)
            self.assertEqual(process.returncode, gate.INTERRUPTED_EXIT, output)
            ran = self.ran(root)
            self.assertNotIn("ran android-e2e", ran)
            self.assertEqual(ran.count("ran android-stop"), 1, output)
            self.assert_all_gone(self.pids(root))

    def test_a_gate_whose_output_nobody_reads_ends_its_steps(self):
        for then_signal in (None, signal.SIGINT):
            with self.subTest(then_signal), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                process = self.gate_process(
                    root,
                    [
                        "middle web - selected -",
                        "after other middle selected -",
                        "long mobile - selected -",
                    ],
                    {"LONG_SECONDS": "60"},
                )
                deadline = time.monotonic() + 30
                while time.monotonic() < deadline and len(self.pids(root)) < 4:
                    time.sleep(0.05)
                self.addCleanup(process.kill)
                process.stdout.close()
                if then_signal is not None:
                    process.send_signal(then_signal)
                self.assertEqual(process.wait(timeout=30), gate.INTERRUPTED_EXIT)
                self.assert_all_gone(self.pids(root))

    def test_sigterm_to_the_gate_ends_every_step_in_its_own_session(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            process = self.gate_process(
                root,
                [
                    "android-boot mobile - selected -",
                    "android-e2e mobile android-boot selected -",
                    "long other - selected -",
                ],
                {"E2E_SECONDS": "60", "LONG_SECONDS": "60", "BAUKIT_GATE_EMULATOR_CORES": "1"},
                start_new_session=True,
            )
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline and len(self.pids(root)) < 4:
                time.sleep(0.05)
            self.assertEqual(len(self.pids(root)), 4, self.ran(root))
            process.send_signal(signal.SIGTERM)
            process.communicate(timeout=20)
            self.assertEqual(process.returncode, gate.INTERRUPTED_EXIT)
            self.assert_all_gone(self.pids(root))


def assert_all_gone(test, pids):
    """Allow init a moment to reap orphans before calling a pid alive."""
    deadline = time.monotonic() + 5
    alive = set(pids)
    while alive and time.monotonic() < deadline:
        alive = {pid for pid in alive if running(pid)}
        time.sleep(0.05)
    test.assertEqual(alive, set(), "step processes still run")


def running(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return pid in gate_processes.live_parents()


def use_an_extra_pid_every_second_time(attempt):
    """Reach every remainder of a pid by 8, which orders a set of two pids.

    On a quiet host each attempt takes the same number of pids. With four of them the attempts
    alternate between two remainders for ever.
    """
    if attempt % 2 == 1:
        subprocess.run(["true"], check=True)


def ready_sleep(ready):
    """A command whose child creates the file, so that the shell already waits for it by then.

    A shell that creates the file itself starts its sleep afterwards. A sleep that starts after the
    gate listed the processes gets no SIGTERM, and the shell runs its trap only once it ends.
    """
    return f"sh -c 'touch {ready}; exec sleep 60'"


def only_child(shell):
    """The one process under the shell. None while the `touch` of `ready_sleep` still runs there."""
    children = gate_processes.tree_of([shell], gate_processes.live_parents()) - {shell}
    return children.pop() if len(children) == 1 else None


class ProcessTreeTests(unittest.TestCase):
    def test_end_process_trees_kills_grandchildren_that_ignore_sigterm(self):
        with tempfile.TemporaryDirectory() as directory:
            pids = Path(directory) / "pids"
            inner = f"trap '' TERM; sleep 60 & echo $$ $! >> {pids}; wait"
            shell = subprocess.Popen(["sh", "-c", f'sh -c "{inner}" & wait'])
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline and not (pids.exists() and pids.read_text()):
                time.sleep(0.05)
            started = time.monotonic()
            gate_processes.end_process_trees([shell.pid], 1)
            shell.wait(timeout=5)
            self.assertLess(time.monotonic() - started, 5)
            assert_all_gone(self, [shell.pid, *(int(pid) for pid in pids.read_text().split())])

    def test_end_process_trees_lets_the_cleanup_of_a_step_finish(self):
        with tempfile.TemporaryDirectory() as directory:
            ready, cleaned = Path(directory) / "ready", Path(directory) / "cleaned"
            script = f"trap 'sleep 1 && touch {cleaned}; exit 143' TERM; {ready_sleep(ready)}"
            shell = subprocess.Popen(["sh", "-c", script])
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline and not ready.exists():
                time.sleep(0.05)
            gate_processes.end_process_trees([shell.pid], 10)
            self.assertEqual(shell.wait(timeout=5), 143)
            self.assertTrue(cleaned.exists())

    def test_end_process_trees_signals_a_shell_before_its_child(self):
        def kill_and_let_the_process_react(pid, signum):
            os_kill(pid, signum)
            time.sleep(0.1)

        os_kill = os.kill
        with tempfile.TemporaryDirectory() as directory:
            ready, cleaned = Path(directory) / "ready", Path(directory) / "cleaned"
            script = f"trap 'touch {cleaned}; exit 143' TERM; {ready_sleep(ready)}"
            for attempt in range(MAX_PID_ORDER_ATTEMPTS):
                use_an_extra_pid_every_second_time(attempt)
                shell = subprocess.Popen(["sh", "-c", script])
                deadline = time.monotonic() + 10
                child = None
                while time.monotonic() < deadline and child is None:
                    time.sleep(0.05)
                    if ready.exists():
                        child = only_child(shell.pid)
                self.assertIsNotNone(child, "the shell never waited for a single child")
                if next(iter({shell.pid, child})) == child:
                    break
                shell.kill()
                shell.wait(timeout=5)
                os_kill(child, signal.SIGKILL)
                ready.unlink()
            else:
                self.fail("the set of both pids always starts with the shell")
            with unittest.mock.patch.object(
                gate_processes.os, "kill", kill_and_let_the_process_react
            ):
                gate_processes.end_process_trees([shell.pid], 5)
            shell.wait(timeout=5)
            self.assertTrue(cleaned.exists())

    def test_end_process_trees_signals_each_process_of_a_group_once(self):
        def react_after(send):
            def send_and_let_the_process_react(pid, signum):
                send(pid, signum)
                time.sleep(0.1)

            return send_and_let_the_process_react

        with tempfile.TemporaryDirectory() as directory:
            ready, cleaned = Path(directory) / "ready", Path(directory) / "cleaned"
            script = (
                f"trap 'trap - TERM; sleep 1; touch {cleaned}; exit 143' TERM; "
                f"touch {ready}; while :; do sleep 0.05; done"
            )
            shell = subprocess.Popen(["sh", "-c", script], start_new_session=True)
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline and not ready.exists():
                time.sleep(0.05)
            with (
                unittest.mock.patch.object(gate_processes.os, "kill", react_after(os.kill)),
                unittest.mock.patch.object(gate_processes.os, "killpg", react_after(os.killpg)),
            ):
                gate_processes.end_process_trees([shell.pid], 10)
            self.assertEqual(shell.wait(timeout=5), 143)
            self.assertTrue(cleaned.exists())

    def test_end_process_trees_kills_a_cleanup_that_outlives_the_grace(self):
        with tempfile.TemporaryDirectory() as directory:
            ready, pid = Path(directory) / "ready", Path(directory) / "pid"
            script = f"trap 'sleep 60 & echo $! > {pid}; wait' TERM; {ready_sleep(ready)}"
            shell = subprocess.Popen(["sh", "-c", script])
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline and not ready.exists():
                time.sleep(0.05)
            gate_processes.end_process_trees([shell.pid], 1)
            shell.wait(timeout=5)
            assert_all_gone(self, [shell.pid, int(pid.read_text())])

    def test_end_process_trees_kills_reparented_orphans_via_process_group(self):
        with tempfile.TemporaryDirectory() as directory:
            orphan_pid_file = Path(directory) / "orphan.pid"
            script = f'sh -c "sleep 60 & echo \\$! > {orphan_pid_file}" & wait $!; sleep 60'
            shell = subprocess.Popen(["sh", "-c", script], start_new_session=True)
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline and not (
                orphan_pid_file.exists() and orphan_pid_file.read_text().strip()
            ):
                time.sleep(0.05)
            orphan_pid = int(orphan_pid_file.read_text().strip())
            gate_processes.end_process_trees([shell.pid], 1)
            shell.wait(timeout=5)
            assert_all_gone(self, [shell.pid, orphan_pid])


class RunnerTests(unittest.TestCase):
    def run_gate(self, steps, failing, *extra, settings_text="", script_body="", env=None):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            script = root / "steps.sh"
            script.write_text(
                textwrap.dedent(f"""\
                if [ "$1" = --list-steps ]; then
                  printf '%s\\n' {" ".join(repr(line) for line in steps)}; exit 0
                fi
                echo "ran $2" >> "{root}/ran"
                case " {" ".join(failing)} " in *" $2 "*) exit 3 ;; esac
            """)
                + script_body
            )
            settings = root / "settings.toml"
            settings.write_text(settings_text)
            command = [
                sys.executable,
                str(SCRIPT),
                "run",
                "--script",
                f"sh {script}",
                "--settings",
                str(settings),
                "--log-dir",
                str(root / "logs"),
                *extra,
            ]
            output = root / "output"
            with output.open("w") as file:
                result = subprocess.run(
                    command,
                    cwd=root,
                    stdout=file,
                    stderr=subprocess.PIPE,
                    text=True,
                    check=False,
                    env={
                        "PATH": "/usr/bin:/bin",
                        "XDG_CACHE_HOME": str(root / "cache"),
                        "BAUKIT_GATE_CORES": "4",
                        "BAUKIT_GATE_DISK_FLOOR_GB": "0",
                        "BAUKIT_GATE_CACHE": "off",
                        "BAUKIT_GATE_ADMISSION": "off",
                        **(env or {}),
                    },
                )
            result.stdout = output.read_text()
            ran = (root / "ran").read_text().split("\n") if (root / "ran").exists() else []
            timings = (
                (root / "logs/timings.txt").read_text()
                if (root / "logs/timings.txt").exists()
                else ""
            )
            lanes = (
                sorted(path.name for path in (root / "logs").glob("*.log"))
                if (root / "logs").exists()
                else []
            )
            self.log_files = {
                str(path.relative_to(root / "logs")): path.read_text()
                for path in (root / "logs").rglob("*")
                if path.is_file()
            }
            return result, ran, timings, lanes

    def test_timings_json_records_each_step_and_the_run(self):
        result, _, _, _ = self.run_gate(
            ["a fast - always -", "b web a selected -", "c mobile - selected -"],
            ["c"],
            env={"BAUKIT_GATE_REQUESTED_AT": "1"},
            script_body='echo "report $BAUKIT_GATE_TEST_REPORT_DIR" > "$BAUKIT_GATE_TEST_REPORT_DIR/r"\n',
        )
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        document = json.loads(self.log_files["timings.json"])
        run = document["run"]
        self.assertEqual(run["mode"], "full")
        self.assertIsNone(run["base"])
        self.assertEqual(run["selected"], ["a", "b", "c"])
        self.assertGreater(run["pre_gate_wait_s"], 0)
        self.assertEqual(set(run["lane_seconds"]), {"fast", "web", "mobile"})
        self.assertIsInstance(run["wall_s"], int)
        steps = {step["name"]: step for step in document["steps"]}
        self.assertEqual(steps["a"]["exit_code"], 0)
        self.assertEqual(steps["a"]["status"], "passed")
        self.assertEqual(steps["c"]["exit_code"], 3)
        self.assertEqual(steps["c"]["lane"], "mobile")
        self.assertFalse(steps["b"]["cached"])
        for step in steps.values():
            self.assertGreaterEqual(step["cores"], 1)
            self.assertLessEqual(step["started_at"], step["ended_at"])
            for key in ("queue_s", "admission_wait_s", "lock_waits_s", "lease_waits_s"):
                self.assertIn(key, step)
        self.assertIn("tests/a/r", self.log_files)
        self.assertIn("timings.json", result.stdout)

    def test_lane_log_lines_carry_the_seconds_since_the_step_started(self):
        result, _, _, _ = self.run_gate(
            ["a fast - always -"], [], script_body="echo first\nsleep 0.3\necho second\n"
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        lines = self.log_files["fast.log"].splitlines()
        self.assertIn("==> a (4 cores)", lines)
        first = next(line for line in lines if line.endswith(" first"))
        second = next(line for line in lines if line.endswith(" second"))
        self.assertRegex(first, r"^\[\+\d+\.\ds\] first$")
        seconds = float(second.removeprefix("[+").split("s]", 1)[0])
        self.assertGreaterEqual(seconds, 0.3, second)
        self.assertNotIn("[+", result.stdout)

    def test_a_lane_over_its_budget_is_a_finding_that_does_not_fail(self):
        result, _, _, _ = self.run_gate(
            ["a web - always -"],
            [],
            settings_text="[quality.lane_budget_seconds]\nfull = 1\nenforce = false\n",
            script_body="sleep 1.6\n",
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(
            "gate: warning: lane web took 2 s, over its 1 s full lane budget by 1 s; this does "
            "not fail the gate while quality.lane_budget_seconds.enforce is false",
            result.stdout,
        )

    def test_an_enforced_lane_budget_fails_the_gate(self):
        result, _, _, _ = self.run_gate(
            ["a web - always -"],
            [],
            settings_text="[quality.lane_budget_seconds]\nfull = 1\nenforce = true\n",
            script_body="sleep 1.6\n",
        )
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("gate: failed lanes: lane budget (web over 1 s)", result.stdout)

    def test_step_costs_charge_cores_on_top_of_the_workers(self):
        result, ran, _, _ = self.run_gate(
            ["a web - always -", "b mobile - always -"],
            [],
            settings_text="[quality.step_costs.a]\ncores = 2\nmemory_gb = 1\n",
            script_body='echo "workers $2 $CARGO_BUILD_JOBS" >> "$(dirname "$0")/ran"\n',
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(
            "costs: external work charged on top of workers: a 2 cores 1 GiB", result.stdout
        )
        self.assertRegex(result.stdout, r"gate: \[web\] a started with 4 cores")
        self.assertIn("workers a 2", ran)

    def test_bad_step_costs_are_refused(self):
        result, ran, _, _ = self.run_gate(
            ["a web - always -"], [], settings_text="[quality.step_costs.a]\ncores = -2\n"
        )
        self.assertEqual(result.returncode, 2)
        self.assertEqual(ran, [])
        self.assertIn("quality.step_costs.a.cores must be an integer of at least 0", result.stderr)

    def test_the_jobserver_reaches_every_step_when_turned_on(self):
        body = 'echo "make $2 $CARGO_BUILD_JOBS $MAKEFLAGS" >> "$(dirname "$0")/ran"\n'
        result, ran, _, _ = self.run_gate(
            ["a web - always -", "b mobile - always -"],
            [],
            settings_text="[quality]\njobserver = true\n",
            script_body=body,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("gate: cargo steps share a jobserver of 4 jobs", result.stdout)
        flags = sorted(line for line in ran if line.startswith("make "))
        self.assertEqual(len(flags), 2)
        for line in flags:
            self.assertRegex(line, r"^make [ab] 4 -j4 --jobserver-auth=fifo:\S+/fifo$")
        result, ran, _, _ = self.run_gate(["a web - always -"], [], script_body=body)
        self.assertIn("make a 4 ", ran)
        self.assertNotIn("jobserver", result.stdout)

    def test_passed_runs_keep_a_short_history(self):
        with tempfile.TemporaryDirectory() as directory:
            history = Path(directory) / "step-seconds.txt"
            history.write_text("a 1 2 3 4 5\n")
            runner = gate.Runner(
                gate.plan(gate.parse_steps("a web - always -\n"), gate.Selection(True, [])),
                gate.RunContext([], Path(directory), {}),
            )
            runner.record("a", 9, "passed")
            self.assertEqual(history.read_text(), "a 2 3 4 5 9\n")
            self.assertEqual(gate.read_expected_seconds(history), {"a": 4})

    def test_a_bad_lane_budget_is_refused(self):
        result, ran, _, _ = self.run_gate(
            ["a web - always -"], [], settings_text="[quality.lane_budget_seconds]\nfull = 0\n"
        )
        self.assertEqual(result.returncode, 2)
        self.assertEqual(ran, [])
        self.assertIn("quality.lane_budget_seconds.full must be a positive integer", result.stderr)

    def test_lanes_run_and_write_timings_and_logs(self):
        result, ran, timings, lanes = self.run_gate(
            ["a fast - always -", "b web a selected -", "c mobile - selected -"], []
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertLess(ran.index("ran a"), ran.index("ran b"))
        self.assertIn("ran c", ran)
        for name in ("a", "b", "c"):
            self.assertRegex(timings, rf"(?m)^{name} \d+$")
        self.assertRegex(timings, r"(?m)^total \d+$")
        self.assertEqual(lanes, ["fast.log", "host.log", "mobile.log", "web.log"])
        self.assertIn("gate: step timings, slowest first", result.stdout)
        self.assertIn("workers: 4 cores across 2 lanes (web, mobile)", result.stdout)

    def test_failed_lane_is_listed_and_dependents_do_not_run(self):
        result, ran, _, _ = self.run_gate(
            ["a fast - always -", "b web a selected -", "c mobile - selected -"], ["a"]
        )
        self.assertEqual(result.returncode, 1)
        self.assertNotIn("ran b", ran)
        self.assertIn("ran c", ran)
        self.assertIn(
            "gate: failed lanes: fast (a failed with exit 3), web (b blocked by a)", result.stdout
        )

    def test_running_steps_share_one_budget(self):
        body = textwrap.dedent("""\
            echo "env $2 $BAUKIT_GATE_WORKERS $BAUKIT_QA_GRADLE_WORKERS" \\
              "$BAUKIT_QA_NATIVE_JOBS" >> "$(dirname "$0")/ran"
            sleep 0.3
        """)
        result, ran, _, _ = self.run_gate(
            [
                "a fast - always -",
                "b web - selected -",
                "c mobile - selected -",
                "android-e2e mobile c selected -",
                "d docs - selected -",
            ],
            [],
            settings_text='[quality]\nlight = ["docs"]\nandroid_emulators = 1\n',
            script_body=body,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("env b 2 2 2", ran)
        self.assertIn("gate: [web] b started with 2 cores", result.stdout)
        self.assertIn("gate: [mobile] c started with 2 cores", result.stdout)
        self.assertIn("gate: [docs] d started with 2 cores, light", result.stdout)
        self.assertRegex(result.stdout, r"gate: \[mobile\] android-e2e started with [2-4] cores")
        self.assertIn(
            "keeps 2 for the emulators, held once only steps of up to 120 s are left before them; "
            "light: docs, fast",
            result.stdout,
        )
        self.assertRegex(
            result.stdout,
            r"gate: \[web\] b started with 2 cores, at \+\d+ s after waiting \d+ s, "
            r"\d+ of \d+ cores free",
        )

    def test_only_emulator_steps_learn_the_cores_the_gate_granted_them(self):
        body = (
            'echo "grant $2 ${BAUKIT_GATE_EMULATOR_CORES_GRANTED:-none}" >> "$(dirname "$0")/ran"\n'
        )
        result, ran, _, _ = self.run_gate(
            ["android-boot mobile - selected -", "b web - selected -"],
            [],
            settings_text="[quality]\nandroid_emulators = 2\n",
            script_body=body,
            env={"BAUKIT_GATE_EMULATOR_CORES_GRANTED": "99"},
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("grant android-boot 4", ran)
        self.assertIn("grant b none", ran)

    def test_the_plan_marks_each_cap_that_is_a_default(self):
        result, _, _, _ = self.run_gate(
            ["android-e2e mobile - selected -", "playwright web - selected -", "b web - always -"],
            [],
            "--plan",
            settings_text="[quality.max_cores]\nplaywright = 6\n",
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(
            "gate: workers: most cores a step gets, step costs on top: "
            "android-e2e 8 (default), playwright 6\n",
            result.stdout,
        )

    def test_the_plan_names_the_browser_workers_and_their_cores(self):
        for settings, workers in (
            ("", 4),
            ("[quality.max_cores]\nplaywright = 6\n", 3),
            ("[gate.worker-caps]\nE2E_WORKERS = 5\n", 5),
        ):
            with self.subTest(settings=settings):
                result, _, _, _ = self.run_gate(
                    ["playwright web - selected -"],
                    [],
                    "--plan",
                    settings_text=settings,
                    env={"BAUKIT_GATE_CORES": "24"},
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn(
                    "gate: workers: a browser worker takes 2 cores, "
                    f"most browser workers a step starts: playwright {workers}\n",
                    result.stdout,
                )

    def test_only_emulator_steps_get_the_emulator_settings(self):
        body = 'echo "emulators $2 ${BAUKIT_QA_ANDROID_EMULATORS:-none}" >> "$(dirname "$0")/ran"\n'
        result, ran, _, _ = self.run_gate(
            [
                "android-boot mobile - selected -",
                "device-tour mobile - selected -",
                "b web - selected -",
            ],
            [],
            settings_text='[quality]\nemulator_steps = ["device-tour"]\n',
            script_body=body,
            env={"BAUKIT_QA_ANDROID_EMULATORS": "1"},
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("emulators android-boot 1", ran)
        self.assertIn("emulators device-tour 1", ran)
        self.assertIn("emulators b none", ran)
        self.assertIn(
            "emulator settings: only android-boot, device-tour get BAUKIT_QA_ANDROID_EMULATORS",
            result.stdout,
        )

    def test_android_e2e_starts_after_the_waited_steps_finish(self):
        body = textwrap.dedent("""\
            case "$2" in rust-clippy|fuzz)
              n=0; until grep -q "android-e2e waits for" "$(dirname "$0")/output"; do
                n=$((n+1)); [ $n -lt 500 ] || exit 9; sleep 0.1
              done ;;
            esac
            echo "end $2" >> "$(dirname "$0")/ran"
        """)
        steps = [
            "a fast - always -",
            "rust-clippy backend - selected -",
            "fuzz fuzz - selected -",
            "android-e2e mobile a selected -",
        ]
        for failing in ([], ["rust-clippy"]):
            with self.subTest(failing=failing):
                result, ran, _, _ = self.run_gate(steps, failing, script_body=body)
                self.assertIn(
                    "gate: waits: android-e2e starts after rust-clippy, fuzz", result.stdout
                )
                self.assertRegex(
                    result.stdout,
                    r"gate: \[mobile\] android-e2e waits for (rust-clippy, )?fuzz to finish",
                )
                self.assertRegex(result.stdout, r"android-e2e stopped waiting after \d+ s")
                started = ran.index("ran android-e2e")
                self.assertLess(ran.index("ran fuzz"), started)
                self.assertLess(ran.index("end fuzz"), started)
                self.assertLess(ran.index("ran rust-clippy"), started)
                self.assertIn("end android-e2e", ran)

    def test_a_failed_heavy_step_prints_the_worst_host_sample(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            (proc / "loadavg").write_text("12.50 6.00 3.00 17/900 4242\n")
            (proc / "meminfo").write_text("MemTotal: 16777216 kB\nMemAvailable: 1048576 kB\n")
            (proc / "pressure").mkdir()
            (proc / "pressure/cpu").write_text(
                "some avg10=42.50 avg60=10.00 avg300=1.00 total=1\n"
                "full avg10=0.00 avg60=0.00 avg300=0.00 total=0\n"
            )
            (proc / "17").mkdir()
            (proc / "17/stat").write_text("17 (qemu-system) R 1 1 1 0 -1 0 0 0 0 0 500 100 0 0\n")
            result, _, _, _ = self.run_gate(
                ["a fast - always -", "b web - selected -", "c docs - selected -"],
                ["a", "b", "c"],
                settings_text='[quality]\nlight = ["docs"]\n',
                env={"BAUKIT_GATE_HOST_PROC": str(proc), "BAUKIT_GATE_HOST_SAMPLE_SECONDS": "0.1"},
            )
        self.assertEqual(result.returncode, 1)
        worst = (
            "worst host sample load 12.50/"
            r"\d+, runnable 17, MemAvailable 1.0 GiB, psi some avg10 cpu 42.50, "
            r"top qemu-system\[17\] \d+%"
        )
        self.assertRegex(
            result.stdout, r"gate: \[web\] b failed with exit 3 in \d+ s; log \S+; " + worst
        )
        self.assertRegex(result.stdout, r"gate: \[fast\] a failed with exit 3 in \d+ s; log \S+\n")
        self.assertRegex(result.stdout, r"gate: \[docs\] c failed with exit 3 in \d+ s; log \S+\n")
        self.assertRegex(result.stdout, r"host samples in \S+/logs/host.log")

    def test_host_log_holds_the_samples(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            (proc / "loadavg").write_text("3.00 2.00 1.00 2/100 1\n")
            body = "sleep 0.5\n"
            root = Path(directory) / "gate"
            root.mkdir()
            result, _, _, _ = self.run_gate(
                ["b web - selected -"],
                [],
                "--log-dir",
                str(root),
                script_body=body,
                env={"BAUKIT_GATE_HOST_PROC": str(proc), "BAUKIT_GATE_HOST_SAMPLE_SECONDS": "0.1"},
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            samples = (root / "host.log").read_text().splitlines()
        self.assertGreaterEqual(len(samples), 2)
        self.assertRegex(samples[0], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ load 3.00/\d+, runnable 2$")

    def test_admission_waits_for_heavy_steps_and_the_summary_shows_queue_time(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            (proc / "loadavg").write_text("999.00 1.00 1.00 1/100 1\n")
            settings = (
                '[quality]\nlight = ["docs"]\n\n[quality.admission]\n'
                "poll_seconds = 0.2\njitter_seconds = 0\nmax_wait_seconds = 1\n"
            )
            result, ran, _, _ = self.run_gate(
                ["a fast - always -", "b web - selected -", "c docs - selected -"],
                [],
                settings_text=settings,
                env={"BAUKIT_GATE_HOST_PROC": str(proc), "BAUKIT_GATE_ADMISSION": "on"},
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("ran b", ran)
        self.assertIn("gate: [web] b waits for the host: load", result.stdout)
        self.assertRegex(
            result.stdout,
            r"gate: \[web\] b starts after \d+ s, past the maximum admission wait, although the host",
        )
        self.assertNotIn("a waits for the host", result.stdout)
        self.assertNotIn("c waits for the host", result.stdout)
        self.assertRegex(result.stdout, r"gate: queue time before steps ran, \d+ s in all")
        self.assertRegex(result.stdout, r"\n  b\s+1 s queued\n")

    def test_a_quiet_step_waits_while_other_steps_start(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            (proc / "loadavg").write_text(f"{os.cpu_count() * 0.5} 1.00 1.00 1/100 1\n")
            result, ran, _, _ = self.run_gate(
                ["a fast - always -", "timing web - selected -", "b backend - selected -"],
                [],
                settings_text=(
                    "[quality.admission]\npoll_seconds = 0.2\njitter_seconds = 0\n"
                    "settle_seconds = 0\nmax_wait_seconds = 2\n"
                    "[quality.admission.quiet_steps]\ntiming = 0.2\n"
                ),
                env={"BAUKIT_GATE_HOST_PROC": str(proc), "BAUKIT_GATE_ADMISSION": "on"},
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("admission: timing starts below 0.2 load per core", result.stdout)
        self.assertIn("gate: [web] timing waits for the host: load 0.50 per core", result.stdout)
        self.assertNotIn("b waits for the host", result.stdout)
        self.assertLess(ran.index("ran b"), ran.index("ran timing"))
        steps = json.loads(self.log_files["timings.json"])["steps"]
        waits = {step["name"]: step["admission_wait_s"] for step in steps}
        self.assertEqual(waits, {"a": 0, "b": 0, "timing": 2})

    def test_unknown_admission_keys_fail(self):
        result, ran, _, _ = self.run_gate(
            ["a fast - always -"], [], settings_text="[quality.admission]\nmax_load = 2\n"
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("quality.admission names unknown key max_load", result.stderr)
        self.assertEqual(ran, [])

    def test_a_backend_step_waits_for_a_product_step_of_the_fast_lane(self):
        for failing, reaped in (([], ["ran reap", "done reap"]), (["reap"], ["ran reap"])):
            with self.subTest(failing=failing):
                _, ran, _, _ = self.run_gate(
                    ["rust-tests backend - selected -", "reap fast - always -"],
                    failing,
                    settings_text='[quality.waits_for]\nrust-tests = ["reap"]\n',
                    script_body='[ "$2" != reap ] || sleep 1\necho "done $2" >> "$(dirname "$0")/ran"\n',
                )
                self.assertEqual(ran, [*reaped, "ran rust-tests", "done rust-tests", ""])

    def test_waits_for_settings_with_unknown_names_fail(self):
        result, ran, _, _ = self.run_gate(
            ["a fast - always -", "b web - selected -"],
            [],
            settings_text='[quality.waits_for]\nb = ["nope"]\n',
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("quality.waits_for.b names unknown lanes or steps: nope", result.stderr)
        self.assertEqual(ran, [])

    def test_settings_of_each_table_are_checked_before_a_step_runs(self):
        cases = {
            "[gate]\ncompiler-cache = 1\n": "gate.compiler-cache must be true or false",
            "[gate.remote.nope]\nmemory-gib = 1\n": "gate.remote names unknown steps: nope",
            '[quality.allow_empty]\nnope = "none yet"\n': "allow_empty names unknown steps: nope",
        }
        for settings, problem in cases.items():
            with self.subTest(settings=settings):
                result, ran, _, _ = self.run_gate(["a fast - always -"], [], settings_text=settings)
                self.assertEqual((result.returncode, ran), (2, []))
                self.assertIn(problem, result.stderr)

    def test_a_shard_of_the_caller_does_not_narrow_the_steps(self):
        _, ran, _, _ = self.run_gate(
            ["a fast - always -"],
            [],
            script_body='echo "shard ${BAUKIT_GATE_SHARD:-none}" >> "$(dirname "$0")/ran"\n',
            env={"BAUKIT_GATE_SHARD": "1/2"},
        )
        self.assertEqual(ran, ["ran a", "shard none", ""])

    def test_worker_caps_reach_every_step(self):
        body = 'echo "env $2 $E2E_WORKERS" >> "$(dirname "$0")/ran"\n'
        result, ran, _, _ = self.run_gate(
            ["a fast - always -", "b web - selected -"],
            [],
            settings_text="[gate.worker-caps]\nE2E_WORKERS = 1\n",
            script_body=body,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("env a 1", ran)
        self.assertIn("env b 1", ran)

    def test_the_nextest_thread_setting_reaches_every_step(self):
        result, ran, _, _ = self.run_gate(
            ["a fast - always -"],
            [],
            settings_text="[gate]\nnextest-threads = 3\n",
            script_body='echo "threads $NEXTEST_TEST_THREADS" >> "$(dirname "$0")/ran"\n',
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("threads 3", ran)
        self.assertIn("gate: workers: nextest runs 3 tests at once", result.stdout)

    def _isolated_path(self, directory: Path) -> str:
        for tool in ("sh", "dirname", "git", "env", "mkdir", "rm", "cat"):
            found = shutil.which(tool, path="/usr/bin:/bin")
            if found and not (directory / tool).exists():
                (directory / tool).symlink_to(found)
        return str(directory)

    def test_the_compiler_cache_reaches_every_step_and_the_flag_turns_it_off(self):
        body = 'echo "wrapper <$RUSTC_WRAPPER> $CARGO_INCREMENTAL" >> "$(dirname "$0")/ran"\n'
        with tempfile.TemporaryDirectory() as directory:
            bin_dir = Path(directory)
            kache = bin_dir / "kache"
            kache.write_text("#!/bin/sh\necho 1.2.3\n")
            kache.chmod(0o755)
            isolated = self._isolated_path(bin_dir)
            for extra, seen, line in (
                ([], f"wrapper <{kache}> 0", f"gate: cache: rustc wrapper {kache}, cache dir"),
                (
                    ["--no-compiler-cache"],
                    "wrapper <> ",
                    "gate: cache: rustc wrapper none (--no-compiler-cache)",
                ),
            ):
                with self.subTest(extra=extra):
                    result, ran, _, _ = self.run_gate(
                        ["a fast - always -"],
                        [],
                        *extra,
                        settings_text="[gate]\ncompiler-cache = true\n",
                        script_body=body,
                        env={"PATH": isolated},
                    )
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertIn(seen, ran)
                    self.assertIn(line, result.stdout)

    def test_sccache_on_path_is_selected_automatically_and_can_be_disabled(self):
        body = (
            'echo "wrapper <$RUSTC_WRAPPER> $CARGO_INCREMENTAL '
            'basedirs=<$SCCACHE_BASEDIRS>" >> "$(dirname "$0")/ran"\n'
        )
        with tempfile.TemporaryDirectory() as directory:
            bin_dir = Path(directory)
            sccache = bin_dir / "sccache"
            sccache.write_text("#!/bin/sh\necho sccache 0.10.0\n")
            sccache.chmod(0o755)
            kache = bin_dir / "kache"
            kache.write_text("#!/bin/sh\necho 1.2.3\n")
            kache.chmod(0o755)
            isolated = self._isolated_path(bin_dir)
            result, ran, _, _ = self.run_gate(
                ["a fast - always -"],
                [],
                settings_text="",
                script_body=body,
                env={"PATH": isolated},
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            wrapper_lines = [entry for entry in ran if entry.startswith("wrapper ")]
            self.assertEqual(len(wrapper_lines), 1, ran)
            self.assertTrue(wrapper_lines[0].startswith(f"wrapper <{sccache}> 0 basedirs=</"))
            self.assertIn(f"gate: cache: rustc wrapper {sccache}, cache dir", result.stdout)

            disabled, ran_disabled, _, _ = self.run_gate(
                ["a fast - always -"],
                [],
                "--no-compiler-cache",
                settings_text="",
                script_body=body,
                env={"PATH": isolated},
            )
            self.assertEqual(disabled.returncode, 0, disabled.stdout + disabled.stderr)
            self.assertIn("wrapper <>  basedirs=<>", ran_disabled)
            self.assertIn("gate: cache: rustc wrapper none (--no-compiler-cache)", disabled.stdout)

    def test_a_server_of_sccache_without_its_folder_stops_the_run_before_the_steps(self):
        with tempfile.TemporaryDirectory() as directory:
            bin_dir = Path(directory)
            for name, body in (
                ("rustc", ""),
                (
                    "sccache",
                    'case "$1" in */rustc) echo "Failed to create temp dir" >&2; exit 2 ;; esac',
                ),
            ):
                (bin_dir / name).write_text(f"#!/bin/sh\n{body}\n")
                (bin_dir / name).chmod(0o755)
            env = {"PATH": self._isolated_path(bin_dir)}
            steps = ["a fast - always -"]
            result, ran, _, _ = self.run_gate(steps, [], env=env)
            self.assertEqual((result.returncode, ran), (2, []), result.stdout)
            self.assertIn("sccache --stop-server", result.stderr)
            for flag in ("--plan", "--no-compiler-cache"):
                result, _, _, _ = self.run_gate(steps, [], flag, env=env)
                self.assertEqual(result.returncode, 0, result.stderr)

    def test_unknown_worker_cap_fails(self):
        result, ran, _, _ = self.run_gate(
            ["a fast - always -"], [], settings_text="[gate.worker-caps]\nNOPE = 2\n"
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("gate.worker-caps names unknown variable NOPE", result.stderr)
        self.assertEqual(ran, [])

    def test_unknown_light_names_fail(self):
        result, ran, _, _ = self.run_gate(
            ["a fast - always -"], [], settings_text='[quality]\nlight = ["nope"]\n'
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("quality.light names unknown lanes or steps: nope", result.stderr)
        self.assertEqual(ran, [])

    def test_plan_prints_steps_without_running(self):
        result, ran, _, _ = self.run_gate(["a fast - always -"], [], "--plan")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(ran, [])
        self.assertIn("gate:   fast/a (full gate)", result.stdout)


TIER_STEPS = gate.parse_steps(
    textwrap.dedent("""
    lint fast - always -
    tests backend - selected -
    e2e cluster - selected -
    proofs proofs - selected -
    """)
)
TIER_SETTINGS = {
    "quality": {
        "tiers": {"release_only": ["e2e", "proofs"]},
        "affected": {"deploy/**": ["cluster"], "src/**": ["backend"], "docs/**": []},
        "shared": ["ci.yml"],
    }
}


class TierTests(unittest.TestCase):
    def full_plan(self, changed):
        selection = gate.tier_selection(changed, TIER_SETTINGS, "origin/main")
        full = gate.plan(TIER_STEPS, gate.Selection(True, ["tier full"]))
        kept, skipped = gate.apply_tier(full, gate.release_only_steps(TIER_SETTINGS), selection)
        return [item.step.name for item in kept], skipped

    def test_full_tier_without_changes_skips_release_only_steps(self):
        names, skipped = self.full_plan([])
        self.assertEqual(names, ["lint", "tests"])
        self.assertEqual(
            skipped,
            [
                "cluster/e2e (release-only, no changed path maps to it)",
                "proofs/proofs (release-only, no changed path maps to it)",
            ],
        )

    def test_full_tier_runs_release_only_steps_a_changed_path_selects(self):
        names, skipped = self.full_plan(["deploy/chart/values.yaml", "docs/a.md"])
        self.assertEqual(names, ["lint", "tests", "e2e"])
        self.assertEqual(skipped, ["proofs/proofs (release-only, no changed path maps to it)"])

    def test_full_tier_runs_everything_for_shared_or_unmapped_paths_or_no_base(self):
        for changed in (["ci.yml"], ["unmapped.txt"], None):
            with self.subTest(changed=changed):
                names, skipped = self.full_plan(changed)
                self.assertEqual(names, ["lint", "tests", "e2e", "proofs"])
                self.assertEqual(skipped, [])

    def test_without_release_only_steps_nothing_is_skipped(self):
        full = gate.plan(TIER_STEPS, gate.Selection(True, ["tier full"]))
        kept, skipped = gate.apply_tier(full, frozenset(), gate.Selection(False, [], set()))
        self.assertEqual(kept, full)
        self.assertEqual(skipped, [])

    def test_tier_settings_are_validated(self):
        cases = {
            "unknown keys: full": {"full": []},
            "unknown steps: nope": {"release_only": ["nope"]},
            "not of mode selected: lint": {"release_only": ["lint"]},
            "release_only does not list: e2e": {"release_run_only": ["e2e"]},
        }
        for message, tiers in cases.items():
            with self.subTest(tiers=tiers):
                error = gate.tiers_error({"quality": {"tiers": tiers}}, TIER_STEPS)
                self.assertIn(message, error or "")
        self.assertIsNone(gate.tiers_error(TIER_SETTINGS, TIER_STEPS))
        self.assertIsNone(gate.tiers_error({}, TIER_STEPS))


class TierPlanTests(unittest.TestCase):
    SETTINGS = textwrap.dedent("""\
        [quality]
        shared = []
        [quality.tiers]
        release_only = ["e2e"]
        [quality.cache.probes]
        shell = "echo fixed"
        [quality.affected]
        "deploy/**" = ["cluster"]
        "src/**" = ["backend"]
    """)

    def git(self, root, *arguments):
        subprocess.run(["git", *arguments], cwd=root, check=True, capture_output=True)

    def plan_output(self, *extra, change=None, base=True):
        with tempfile.TemporaryDirectory() as directory:
            return self.gate_output(Path(directory), "--plan", *extra, change=change, base=base)

    def gate_output(self, root, *extra, change=None, base=True, cache="off"):
        script = root / "steps.sh"
        if not script.exists():
            script.write_text(
                'if [ "$1" = --list-steps ]; then\n'
                "  printf '%s\\n' 'lint fast - always -' 'tests backend - selected -' "
                "'e2e cluster - selected -'\n"
                "  exit 0\n"
                "fi\n"
                f'echo "ran $2" >> "{root}/ran"\n'
            )
        if not (root / ".git").exists():
            (root / "settings.toml").write_text(self.SETTINGS)
            (root / ".gitignore").write_text("logs/\nsteps.sh\nsettings.toml\nran\nhome/\n")
            self.git(root, "init", "-q")
            self.git(root, "add", ".gitignore")
            self.git(root, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "init")
            if base:
                self.git(root, "update-ref", "refs/remotes/origin/main", "HEAD")
        if change:
            (root / change).parent.mkdir(parents=True, exist_ok=True)
            (root / change).write_text("x\n")
        result = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "run",
                "--script",
                f"sh {script}",
                "--settings",
                str(root / "settings.toml"),
                "--log-dir",
                str(root / "logs"),
                *extra,
            ],
            cwd=root,
            capture_output=True,
            text=True,
            check=False,
            env={
                "PATH": os.environ["PATH"],
                "RUSTC_WRAPPER": "",
                "HOME": str(root / "home"),
                "XDG_CACHE_HOME": str(root / "home/cache"),
                "BAUKIT_GATE_DISK_FLOOR_GB": "0",
                "PYTHONPATH": str(Path(sys.modules["process_runner"].__file__).parent),
                "BAUKIT_GATE_CORES": "4",
                "BAUKIT_GATE_CACHE": cache,
                "BAUKIT_GATE_ADMISSION": "off",
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result.stdout

    def test_clean_full_tier_lists_the_skipped_step_and_why(self):
        output = self.plan_output()
        self.assertIn("gate: tier full", output)
        self.assertIn("gate: no changes since the merge base with origin/main", output)
        self.assertIn("gate:   backend/tests (full gate)", output)
        self.assertNotIn("gate:   cluster/e2e", output)
        self.assertIn(
            "gate: skipped cluster/e2e (release-only, no changed path maps to it)", output
        )

    def test_full_tier_runs_a_release_only_step_its_paths_select(self):
        output = self.plan_output(change="deploy/x.yaml")
        self.assertIn("gate: deploy/x.yaml matches deploy/**: cluster", output)
        self.assertIn("gate:   cluster/e2e (release-only, selected by cluster)", output)
        self.assertNotIn("gate: skipped", output)

    def test_full_tier_without_a_merge_base_runs_everything(self):
        output = self.plan_output(base=False)
        self.assertIn("no merge base with origin/main: release-only steps run", output)
        self.assertIn("gate:   cluster/e2e (release-only, a change forces the full gate)", output)

    def test_release_after_a_full_run_runs_only_the_skipped_steps(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.gate_output(root, cache="on")
            self.assertEqual(
                sorted((root / "ran").read_text().splitlines()), ["ran lint", "ran tests"]
            )
            (root / "ran").unlink()
            output = self.gate_output(root, "--tier", "release", cache="on")
            self.assertEqual((root / "ran").read_text().split(), ["ran", "e2e"], output)

    def test_no_change_brings_a_release_run_step_into_another_run(self):
        settings = self.SETTINGS.replace(
            'release_only = ["e2e"]', 'release_only = ["e2e"]\nrelease_run_only = ["e2e"]'
        )
        with unittest.mock.patch.object(type(self), "SETTINGS", settings):
            for extra, change in (
                ((), "deploy/x.yaml"),
                ((), "unmapped.txt"),
                (("--affected", "HEAD"), "deploy/x.yaml"),
                (("--affected", "HEAD"), "unmapped.txt"),
            ):
                with self.subTest(extra=extra, change=change):
                    output = self.plan_output(*extra, change=change)
                    self.assertNotIn("gate:   cluster/e2e", output)
                    self.assertIn(
                        "gate: skipped cluster/e2e (runs only with --tier release)", output
                    )
            self.assertIn("gate:   cluster/e2e", self.plan_output("--tier", "release"))
            self.assertIn("gate:   cluster/e2e", self.plan_output("--only", "e2e"))

    def test_release_tier_runs_everything(self):
        output = self.plan_output("--tier", "release")
        self.assertIn("gate: tier release", output)
        self.assertIn("gate:   cluster/e2e (full gate)", output)
        self.assertNotIn("gate: skipped", output)


ONLY_STEPS = (
    "lint fast - always -",
    "drift fast - affected -",
    "install ts - always -",
    "build ts install selected -",
    "fixture fixtures build selected -",
    "rust-tests backend - selected -",
    "e2e cluster - selected -",
)


class PinnedToolTests(unittest.TestCase):
    PINS = '"npm:corepack" = "0.37.0"\nnode = "26.15.1"\n'

    def gate(self, pins, versions, *extra):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "mise.toml").write_text(f"[tools]\n{pins}")
            (root / "settings.toml").write_text("")
            (root / "steps.sh").write_text(
                "if [ \"$1\" = --list-steps ]; then echo 'a fast - always -'; exit 0; fi\n"
                'echo "$2" >> ran\n'
            )
            programs = root / "programs"
            programs.mkdir()
            for tool in ("sh", "git"):
                (programs / tool).symlink_to(shutil.which(tool))
            for command, version in versions.items():
                program = programs / command
                program.write_text(f"#!/bin/sh\necho {version}\n")
                program.chmod(0o755)
            command = [sys.executable, str(SCRIPT), "run", "--script", f"sh {root}/steps.sh"]
            result = subprocess.run(
                [*command, "--settings", "settings.toml", "--log-dir", "logs", *extra],
                cwd=root,
                capture_output=True,
                text=True,
                check=False,
                env={
                    "PATH": str(programs),
                    "XDG_CACHE_HOME": str(root / "cache"),
                    "BAUKIT_GATE_DISK_FLOOR_GB": "0",
                    "BAUKIT_GATE_CACHE": "off",
                    "BAUKIT_GATE_ADMISSION": "off",
                },
            )
            return result, (root / "ran").exists()

    def test_another_node_or_corepack_stops_the_gate_before_the_first_step(self):
        for versions, message in (
            (
                {"node": "v26.10.0", "corepack": "0.37.0"},
                "node is v26.10.0, mise.toml pins 26.15.1",
            ),
            ({"node": "v26.15.10", "corepack": "0.37.0"}, "node is v26.15.10, mise.toml pins"),
            ({"node": "v26.15.1", "corepack": "0.34.0"}, "corepack is 0.34.0, mise.toml pins"),
            ({"node": "v26.15.1"}, "corepack is missing, mise.toml pins 0.37.0"),
        ):
            with self.subTest(message=message):
                result, ran = self.gate(self.PINS, versions)
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn(message, result.stderr)
                self.assertIn("mise install", result.stderr)
                self.assertFalse(ran)

    def test_the_pinned_tools_and_a_repository_without_pins_run(self):
        pinned = {"node": "v26.15.1", "corepack": "0.37.0"}
        for pins, versions in ((self.PINS, pinned), ('rust = "1.100.1"\n', {})):
            with self.subTest(pins=pins):
                result, ran = self.gate(pins, versions)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertTrue(ran)

    def test_a_plan_needs_no_pinned_tools(self):
        result, ran = self.gate(self.PINS, {}, "--plan")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse(ran)


class OnlyTests(unittest.TestCase):
    SETTINGS = textwrap.dedent("""\
        [quality]
        shared = []
        [quality.tiers]
        release_only = ["e2e"]
        [quality.cache.probes]
        shell = "echo fixed"
        [quality.affected]
        "deploy/**" = ["cluster"]
        "src/**" = ["backend"]
        "web/**" = ["fixtures"]
    """)

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        lines = " ".join(repr(line) for line in ONLY_STEPS)
        (self.root / "steps.sh").write_text(
            f"if [ \"$1\" = --list-steps ]; then printf '%s\\n' {lines}; exit 0; fi\n"
            f'echo "$2" >> "{self.root}/ran"\n'
        )
        (self.root / "settings.toml").write_text(self.SETTINGS)
        (self.root / ".gitignore").write_text("logs/\nsteps.sh\nsettings.toml\nran\nhome/\n")
        self.git("init", "-q")
        self.commit(".gitignore")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")

    def git(self, *arguments):
        subprocess.run(["git", *arguments], cwd=self.root, check=True, capture_output=True)

    def commit(self, path):
        file = self.root / path
        if not file.exists():
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text(f"{path}\n")
        self.git("add", path)
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", path)

    def gate(self, *extra, status=0):
        (self.root / "ran").unlink(missing_ok=True)
        result = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "run",
                "--script",
                f"sh {self.root / 'steps.sh'}",
                "--settings",
                str(self.root / "settings.toml"),
                "--log-dir",
                str(self.root / "logs"),
                *extra,
            ],
            cwd=self.root,
            capture_output=True,
            text=True,
            check=False,
            env={
                "PATH": os.environ["PATH"],
                "RUSTC_WRAPPER": "",
                "HOME": str(self.root / "home"),
                "XDG_CACHE_HOME": str(self.root / "home/cache"),
                "BAUKIT_GATE_DISK_FLOOR_GB": "0",
                "PYTHONPATH": str(Path(sys.modules["process_runner"].__file__).parent),
                "BAUKIT_GATE_CORES": "4",
                "BAUKIT_GATE_ADMISSION": "off",
            },
        )
        self.assertEqual(result.returncode, status, result.stdout + result.stderr)
        ran = self.root / "ran"
        return result, sorted(ran.read_text().split()) if ran.exists() else []

    def test_an_only_pass_is_stored_and_a_full_run_takes_it_from_the_cache(self):
        result, ran = self.gate("--only", "lint")
        self.assertEqual(ran, ["lint"])
        self.assertIn("gate:   fast/lint (named by --only)", result.stdout)
        self.assertIn("gate: lint pass stored in the result cache", result.stdout)
        result, ran = self.gate()
        self.assertIn("gate: [fast] lint cached (passed at", result.stdout)
        self.assertNotIn("lint", ran)

    def test_a_named_release_only_step_runs_in_the_full_tier(self):
        result, ran = self.gate("--only", "e2e")
        self.assertEqual(ran, ["e2e"])
        self.assertNotIn("gate: skipped", result.stdout)
        result, ran = self.gate("--tier", "release")
        self.assertIn("gate: [cluster] e2e cached (passed at", result.stdout)
        self.assertNotIn("e2e", ran)

    def test_the_steps_a_named_step_runs_after_run_too(self):
        result, ran = self.gate("--only", "fixture")
        self.assertEqual(ran, ["build", "fixture", "install"])
        self.assertIn("gate:   ts/install (runs before build)", result.stdout)
        self.assertIn("gate:   ts/build (runs before fixture)", result.stdout)
        self.assertIn("gate: only fixture and the steps they run after", result.stdout)
        _, ran = self.gate("--only", "fixture")
        self.assertEqual(ran, [])

    def test_a_scoped_pass_counts_only_for_the_scope_it_ran(self):
        self.commit("src/lib.rs")
        _, ran = self.gate("--only", "rust-tests", "--affected", "HEAD~1")
        self.assertEqual(ran, ["rust-tests"])
        result, ran = self.gate("--affected", "HEAD~1")
        self.assertIn("gate: [backend] rust-tests cached (passed at", result.stdout)
        _, ran = self.gate()
        self.assertIn("rust-tests", ran)
        self.commit("src/main.rs")
        _, ran = self.gate("--only", "rust-tests")
        self.assertEqual(ran, ["rust-tests"])
        _, ran = self.gate("--affected", "HEAD~1")
        self.assertIn("rust-tests", ran)

    def test_bad_combinations_fail_with_the_reason(self):
        cases = {
            ("--only", "lint", "--tier", "release"): "drop --tier",
            ("--only", "lint", "--tier", "full"): "drop --tier",
            ("--only", ","): "needs one or more step names",
            ("--only", "lint,nope"): "unknown steps: nope",
            ("--only", "drift"): "leaves out: drift (steps of mode affected run only",
            ("--only", "rust-tests", "--affected", "HEAD"): "--affected HEAD does not select",
        }
        for arguments, message in cases.items():
            with self.subTest(arguments=arguments):
                result, ran = self.gate(*arguments, status=2)
                self.assertIn(message, result.stderr)
                self.assertEqual(ran, [])


class SummaryTests(unittest.TestCase):
    def test_unrun_steps_are_listed_as_not_run(self):
        with tempfile.TemporaryDirectory() as directory:
            step = gate.Step("a", "fast", (), "always", frozenset({"a", "fast"}))
            context = gate.RunContext(["missing-gate-binary"], Path(directory), {})
            runner = gate.Runner([gate.PlannedStep(step, "full gate")], context)
            runner.status.clear()
            runner.run_lane = lambda lane, steps: None
            failures = runner.run()
        self.assertEqual(failures, ["fast (a not run)"])


class SpecPurposeTests(unittest.TestCase):
    def test_protected_specs_cannot_be_logic_only(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "qa-axe.spec.ts").write_text("test('x', { tag: '@logic' }, () => {});\n")
            (root / "cart.spec.ts").write_text("test('x', { tag: '@logic' }, () => {});\n")
            violations = gate.protected_spec_violations(root)
            self.assertEqual(len(violations), 1)
            self.assertIn("qa-axe.spec.ts", violations[0])


class RemotePreferTests(unittest.TestCase):
    def runner(self, prefer, admission=None):
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: shutil.rmtree(directory, ignore_errors=True))
        gate_remote = sys.modules["gate_remote"]
        step = gate.Step("rust-tests", "backend", (), "selected", frozenset({"rust-tests"}))
        facts = gate_remote.GateFacts(
            ("sh", "steps.sh"), "baukit.toml", {"rust-tests": ()}, {}, 1024, {}
        )
        remote = gate_remote.Remote(
            steps={"rust-tests": gate_remote.RemoteStep("rust-tests", 1)},
            hosts=(gate_remote.Host("builder", "builder"),),
            run=gate_remote.Run("1-abc", "repo", {"head": "0" * 40}),
            gate=facts,
            prefer=prefer,
        )
        context = gate.RunContext(["sh", "steps.sh"], directory, {}, remote=remote)
        sharing = gate.HostSharing(admission=admission)
        return gate.Runner([gate.PlannedStep(step, "full gate")], context, sharing=sharing), step

    def test_prefer_runs_remote_without_admission_and_falls_back_on_no_host(self):
        runner, step = self.runner(prefer=True, admission=None)
        log = runner.log_directory / "backend.log"
        with unittest.mock.patch.object(runner, "run_step_process", return_value=0) as spawn:
            self.assertTrue(runner.run_elsewhere("backend", step, log))
            self.assertEqual(spawn.call_count, 1)
        with unittest.mock.patch.object(
            runner, "run_step_process", return_value=gate.NO_HOST_EXIT
        ) as spawn:
            self.assertIsNone(runner.run_elsewhere("backend", step, log))
            self.assertEqual(spawn.call_count, 1)

    def test_auto_stays_local_without_admission_or_pressure(self):
        runner, step = self.runner(prefer=False, admission=None)
        log = runner.log_directory / "backend.log"
        with unittest.mock.patch.object(runner, "run_step_process") as spawn:
            self.assertIsNone(runner.run_elsewhere("backend", step, log))
            spawn.assert_not_called()
        quiet = unittest.mock.Mock()
        quiet.pressure.return_value = ([], None)
        runner, step = self.runner(prefer=False, admission=quiet)
        with unittest.mock.patch.object(runner, "run_step_process") as spawn:
            self.assertIsNone(runner.run_elsewhere("backend", step, log))
            spawn.assert_not_called()


class PlanJsonTests(unittest.TestCase):
    STEPS = (
        "lint fast - always -",
        "drift fast - affected -",
        "rust-tests backend - selected -",
        "ts-check ts - selected -",
        "e2e cluster - selected -",
        "e2e-nodes cluster-nodes - selected -",
    )
    SETTINGS = textwrap.dedent("""\
        [quality]
        shared = []
        docs_only = ["docs/**"]
        [quality.tiers]
        release_only = ["e2e", "e2e-nodes"]
        release_run_only = ["e2e-nodes"]
        [quality.cache.probes]
        broken = "false"
        [quality.affected]
        "docs/**" = []
        "src/**" = ["backend"]
        "web/**" = ["ts"]
        "deploy/**" = ["cluster"]
    """)

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        lines = " ".join(repr(line) for line in self.STEPS)
        (self.root / "steps.sh").write_text(
            f"if [ \"$1\" = --list-steps ]; then printf '%s\\n' {lines}; exit 0; fi\nexit 1\n"
        )
        (self.root / "settings.toml").write_text(self.SETTINGS)
        (self.root / ".gitignore").write_text("logs/\nsteps.sh\nsettings.toml\nhome/\n")
        self.git("init", "-q")
        self.commit(".gitignore")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")

    def git(self, *arguments):
        subprocess.run(["git", *arguments], cwd=self.root, check=True, capture_output=True)

    def commit(self, path):
        file = self.root / path
        if not file.exists():
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text(f"{path}\n")
        self.git("add", path)
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", path)

    def run_gate(self, *extra, status=0):
        result = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "run",
                "--script",
                f"sh {self.root / 'steps.sh'}",
                "--settings",
                str(self.root / "settings.toml"),
                "--log-dir",
                str(self.root / "logs"),
                *extra,
            ],
            cwd=self.root,
            capture_output=True,
            text=True,
            check=False,
            env={
                "PATH": os.environ["PATH"],
                "RUSTC_WRAPPER": "",
                "HOME": str(self.root / "home"),
                "PYTHONPATH": str(Path(sys.modules["process_runner"].__file__).parent),
            },
        )
        self.assertEqual(result.returncode, status, result.stdout + result.stderr)
        return result

    def test_full_plan_json_is_pure_valid_json_with_tier_skips(self):
        result = self.run_gate("--plan", "--json")
        self.assertNotIn("gate:", result.stdout)
        payload = json.loads(result.stdout)
        self.assertEqual(payload["mode"], "full")
        self.assertEqual(payload["tier"], "full")
        self.assertTrue(payload["full_gate"])
        self.assertIsNone(payload["base"])
        self.assertEqual(payload["steps"], ["lint", "rust-tests", "ts-check"])
        self.assertEqual(payload["lanes"], ["backend", "fast", "ts"])
        self.assertEqual(
            payload["skipped"],
            [
                {
                    "step": "e2e-nodes",
                    "lane": "cluster-nodes",
                    "reason": "runs only with --tier release",
                },
                {
                    "step": "e2e",
                    "lane": "cluster",
                    "reason": "release-only, no changed path maps to it",
                },
            ],
        )
        self.assertEqual(
            payload["step_reasons"],
            {"lint": "full gate", "rust-tests": "full gate", "ts-check": "full gate"},
        )

    def test_release_tier_plan_json_includes_release_only_and_release_run_only_steps(self):
        result = self.run_gate("--tier", "release", "--plan", "--json")
        payload = json.loads(result.stdout)
        self.assertEqual(payload["mode"], "full")
        self.assertEqual(payload["tier"], "release")
        self.assertTrue(payload["full_gate"])
        self.assertIsNone(payload["base"])
        self.assertEqual(payload["steps"], ["e2e", "e2e-nodes", "lint", "rust-tests", "ts-check"])
        self.assertEqual(payload["lanes"], ["backend", "cluster", "cluster-nodes", "fast", "ts"])
        self.assertEqual(payload["skipped"], [])

    def test_affected_docs_only_plan_json_selects_fast_checks_only(self):
        self.commit("docs/guide.md")
        result = self.run_gate("--affected", "HEAD~1", "--plan", "--json")
        payload = json.loads(result.stdout)
        self.assertEqual(payload["mode"], "affected")
        self.assertEqual(payload["tier"], "full")
        self.assertFalse(payload["full_gate"])
        self.assertEqual(payload["base"], "HEAD~1")
        self.assertEqual(payload["steps"], ["drift", "lint"])
        self.assertEqual(payload["lanes"], ["fast"])
        self.assertEqual(payload["skipped"], [])
        self.assertEqual(payload["step_reasons"], {"drift": "fast check", "lint": "fast check"})

    def test_affected_single_lane_plan_json(self):
        self.commit("src/lib.rs")
        result = self.run_gate("--affected", "HEAD~1", "--plan", "--json")
        payload = json.loads(result.stdout)
        self.assertEqual(payload["mode"], "affected")
        self.assertFalse(payload["full_gate"])
        self.assertEqual(payload["base"], "HEAD~1")
        self.assertEqual(payload["steps"], ["drift", "lint", "rust-tests"])
        self.assertEqual(payload["lanes"], ["backend", "fast"])
        self.assertEqual(payload["step_reasons"]["rust-tests"], "selected by backend")

    def test_affected_shared_path_triggers_full_gate_except_release_run_only(self):
        self.commit("Makefile")
        result = self.run_gate("--affected", "HEAD~1", "--plan", "--json")
        payload = json.loads(result.stdout)
        self.assertEqual(payload["mode"], "full")
        self.assertTrue(payload["full_gate"])
        self.assertEqual(payload["base"], "HEAD~1")
        self.assertEqual(payload["steps"], ["e2e", "lint", "rust-tests", "ts-check"])
        self.assertEqual(
            payload["skipped"],
            [
                {
                    "step": "e2e-nodes",
                    "lane": "cluster-nodes",
                    "reason": "runs only with --tier release",
                }
            ],
        )

    def test_json_without_plan_exits_2_with_clear_error(self):
        result = self.run_gate("--json", status=2)
        self.assertEqual(result.stdout, "")
        self.assertIn("--json requires --plan", result.stderr)


class SettingsTests(unittest.TestCase):
    def test_settings_parse(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "baukit.toml"
            path.write_text('[quality.affected]\n"web/**" = ["web"]\n')
            self.assertEqual(gate.load_settings(path)["quality"]["affected"], {"web/**": ["web"]})

    def test_report_partial_lists_partial_steps_and_skips_untested(self):
        gate_counts = importlib.import_module("gate_counts")
        runner = type("Runner", (), {})()
        runner.records = {
            "mutants": gate.StepRecord(
                "mutants",
                "mutants",
                counts=gate_counts.StepCounts(
                    9, 405, "", partial="tested 9, 405 left for the next run"
                ),
            ),
            "other": gate.StepRecord(
                "other",
                "fast",
                counts=gate_counts.StepCounts(0, 0, "", untested="no time left", partial="ignored"),
            ),
            "unit": gate.StepRecord("unit", "fast", counts=gate_counts.StepCounts(5, 0, "")),
        }
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            gate.report_untested(runner)
            gate.report_partial(runner)
        self.assertEqual(
            buffer.getvalue().splitlines(),
            [
                "gate: NOT TESTED: other (no time left)",
                "gate: partly tested: mutants (tested 9, 405 left for the next run)",
            ],
        )


if __name__ == "__main__":
    unittest.main()
