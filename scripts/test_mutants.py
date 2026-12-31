from __future__ import annotations

import contextlib
import io
import json
import os
import re
import tempfile
import time
import tomllib
import unittest
from pathlib import Path
from unittest import mock

from process_runner import run_process
from stryker_results import incremental_file
from test_verification_scripts import load

mutants = load("mutants")


def write_budget(root: Path, first_run: float, later: float) -> None:
    path = root / mutants.SETTINGS
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        "[quality.mutants_budget_seconds]\n"
        f"build = {BUILD_LIMIT_SECONDS}\nfirst_run = {first_run}\nlater = {later}\n"
    )


def without_a_shared_build() -> contextlib.AbstractContextManager[None]:
    return contextlib.nullcontext()


BUILD_LIMIT_SECONDS = 900
KILL_SECONDS = 10


class LineRangesTest(unittest.TestCase):
    def test_reads_the_added_ranges_and_skips_pure_deletions(self) -> None:
        diff = "@@ -3 +3 @@\n-a\n+b\n@@ -10,2 +9,0 @@\n-c\n-d\n@@ -20,0 +20,4 @@\n+e\n"
        self.assertEqual(mutants.line_ranges(diff), [(3, 3), (20, 23)])


class ChangedLinesTest(unittest.TestCase):
    def test_takes_only_shipped_typescript_sources(self) -> None:
        source = "typescript/packages/csp/src"
        names = [
            f"{source}/headers.ts",
            f"{source}/test-support-policy.ts",
            f"{source}/headers.test.ts",
            f"{source}/sign-in.browser.test.tsx",
            f"{source}/types.d.ts",
            f"{source}/test-support.ts",
            f"{source}/test-support/accounts.ts",
        ]

        def fake_git(*arguments: str) -> str:
            return "\n".join(names) if "--name-only" in arguments else "@@ -1 +1 @@\n"

        with (
            mock.patch.object(mutants, "git", fake_git),
            mock.patch.object(mutants, "mutated_packages", lambda: ["csp"]),
        ):
            changes = mutants.changed_lines("base")
        self.assertEqual(
            changes, {"csp": {"src/headers.ts": [(1, 1)], "src/test-support-policy.ts": [(1, 1)]}}
        )


class RustDiffBudgetTest(unittest.TestCase):
    """The rust-diff step runs only when the estimate from the last full run fits the budget."""

    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.ran: list[str] = []
        patches = [
            mock.patch.object(mutants, "ROOT", self.root),
            mock.patch.object(mutants, "rust_diff_file", lambda workspace, *_: Path(workspace)),
            mock.patch.object(
                mutants,
                "listed_mutants",
                lambda workspace, *_: [{"package": "demo"}] * self.counts[workspace],
            ),
            mock.patch.object(mutants, "run_cargo_mutants", self.fake_run),
            mock.patch.object(mutants, "diff_build", without_a_shared_build),
            mock.patch.object(mutants, "survivors", lambda _: 0),
        ]
        for patch in patches:
            patch.start()
            self.addCleanup(patch.stop)
        write_budget(self.root, 300, 60)
        self.counts = {"rust": 10, "cli": 0}

    def fake_run(self, _database: object, run: mutants.CargoRun, _budget: object) -> int:
        self.ran.append(run.workspace)
        return 0

    def store(self, seconds_per_mutant: float) -> None:
        state = self.root / mutants.STATE
        state.mkdir(parents=True)
        timing = {"rust": {"seconds_per_mutant": seconds_per_mutant}}
        (state / mutants.TIMING).write_text(json.dumps(timing))

    def run_step(self, *arguments: str) -> tuple[int, str]:
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = mutants.main(["rust-diff", "--base", "base", *arguments])
        return status, output.getvalue()

    def test_defers_an_estimate_over_the_budget(self) -> None:
        self.store(7.0)
        status, output = self.run_step()
        self.assertEqual(status, 0)
        self.assertIn("estimate 70 s for 10 mutants is over 60 s; deferred to nightly", output)
        self.assertEqual(self.ran, [])

    def test_runs_the_workspaces_with_mutants_when_the_estimate_fits(self) -> None:
        self.store(6.0)
        status, _ = self.run_step()
        self.assertEqual(status, 0)
        self.assertEqual(self.ran, ["rust"])

    def test_no_budget_runs_without_timing(self) -> None:
        status, _ = self.run_step("--no-budget")
        self.assertEqual(status, 0)
        self.assertEqual(self.ran, ["rust"])

    def test_a_diff_without_mutants_runs_nothing(self) -> None:
        self.counts = {"rust": 0, "cli": 0}
        status, output = self.run_step()
        self.assertEqual(status, 0)
        self.assertNotIn("deferred", output)
        self.assertEqual(self.ran, [])

    def test_no_defer_runs_budgeted_when_estimate_is_over_budget(self) -> None:
        self.store(7.0)
        budgeted = mock.Mock(return_value=0)
        with (
            mock.patch.object(mutants, "rust_candidates", return_value=[]),
            mock.patch.object(mutants, "shared_servers"),
            mock.patch.object(mutants.BudgetedRun, "run", budgeted),
        ):
            status, output = self.run_step("--no-defer", "--budget", "50")
        self.assertEqual(status, 0)
        self.assertNotIn("deferred", output)
        budgeted.assert_called_once()
        self.assertEqual(budgeted.call_args[0][0], 50.0)


class BudgetedStepTest(unittest.TestCase):
    """Without the timing of a full run, the diff steps test changed lines within a budget."""

    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.tested: list[str] = []
        self.now = 0.0
        self.build_seconds = 0.0
        self.build_limits: list[float] = []
        self.finished_crates = 0
        self.packages = [{"name": "demo", "features": {}}]
        self.caught_by_the_workspace: set[str] = set()
        self.workspace_seconds = 0.0
        self.mutant_seconds = 0.0
        self.unmutated_seconds = 0.0
        self.summaries = {"a": "CaughtMutant", "b": "CaughtMutant", "guarded": "CaughtMutant"}
        policy = mutants.survivor_policy()
        for target, name, value in (
            (mutants, "ROOT", self.root),
            (mutants.time, "monotonic", lambda: self.now),
            (mutants, "rust_diff_file", lambda workspace, *_: Path(workspace)),
            (mutants, "listed_mutants", self.listed),
            (mutants, "run_cargo_mutants", self.run_cargo),
            (mutants, "build_tests", self.build_tests),
            (mutants, "diff_build", without_a_shared_build),
            (mutants, "cargo_metadata", lambda _: {"packages": self.packages}),
            (mutants, "run_turbo_mutate", self.run_turbo),
            (mutants, "survivors", lambda found: policy.main(["--root", str(self.root), *found])),
            (mutants, "changed_lines", lambda _: self.changes),
            (policy, "guarded_files", lambda *_: {"rust/guarded.rs"}),
        ):
            patch = mock.patch.object(target, name, value)
            patch.start()
            self.addCleanup(patch.stop)
        for name in self.summaries:
            self.write(f"rust/{name}.rs", name)
        self.changes: dict = {}
        self.unfiltered: list[str] = []
        self.without_mutants: set[str] = set()
        self.tested_before_the_cut = 0
        write_budget(self.root, 30, 20)

    def write(self, name: str, text: str) -> None:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def listed(self, workspace: str, *_: str) -> list[dict]:
        if workspace != "rust":
            return []
        return [self.mutant(name) for name in self.summaries]

    def mutant(self, name: str) -> dict:
        return {
            "name": f"{name}.rs:1:1: replace {name} with ()",
            "file": f"{name}.rs",
            "package": "demo",
            "span": {"start": {"line": 1}},
        }

    def in_time(self, seconds: float, deadline: float) -> bool:
        """Let the seconds pass, or those until the deadline."""
        ends = self.now + seconds
        self.now = min(ends, deadline)
        return ends <= deadline

    def build_tests(self, _shared: object, _batch: list, ends: float) -> tuple[int | None, int]:
        self.build_limits.append(ends - self.now)
        status = 0 if self.in_time(self.build_seconds, ends) else None
        return status, self.finished_crates

    def run_cargo(
        self, _database: object, run: mutants.CargoRun, budget: mutants.Budget
    ) -> int | None:
        if not self.in_time(self.unmutated_seconds, budget.ends):
            return None
        if not budget.started:
            budget.start()
        whole_workspace = run.package is None
        seconds = self.workspace_seconds if whole_workspace else self.mutant_seconds
        if not self.in_time(seconds, budget.ends):
            return None
        outcomes = [{"scenario": "Baseline", "summary": "Success"}]
        for flag, pattern in zip(run.filters[::2], run.filters[1::2], strict=True):
            if flag != "--re":
                continue
            name = next(
                name for name in self.summaries if re.search(pattern, self.mutant(name)["name"])
            )
            self.tested.append(f"{name} in workspace" if whole_workspace else name)
            caught = whole_workspace and name in self.caught_by_the_workspace
            outcomes.append(
                {
                    "scenario": {"Mutant": self.mutant(name)},
                    "summary": "CaughtMutant" if caught else self.summaries[name],
                    "phase_results": [{"duration": 2}],
                }
            )
        for name in self.unfiltered:
            scenario = {"Mutant": self.mutant(name)}
            outcomes.append({"scenario": scenario, "summary": "CaughtMutant"})
        path = mutants.cargo_outcomes(run.output)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({"outcomes": outcomes}))
        return 0

    def run_turbo(self, packages: list[str], arguments: list[str], deadline: float) -> int | None:
        if not self.in_time(self.build_seconds, deadline):
            listed = [{"status": "Killed", "duration": 5}] * self.tested_before_the_cut
            saved = {"files": {"src/index.ts": {"mutants": [{"status": "Killed"}, *listed]}}}
            self.write(str(incremental_file(packages[0])), json.dumps(saved))
            return None
        self.tested.append(arguments[1])
        name = arguments[1].partition(":")[0]
        mutant = {"status": self.summaries.get(name, "Killed"), "location": {"start": {"line": 1}}}
        found = [] if name in self.without_mutants else [mutant]
        report = mutants.stryker_report(packages[0])
        report.parent.mkdir(parents=True, exist_ok=True)
        report.write_text(json.dumps({"files": {name: {"mutants": found}}}))
        return 0

    def step(self, command: str = "rust-diff") -> tuple[int, str]:
        self.tested.clear()
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = mutants.main([command, "--base", "base"])
        return status, output.getvalue()

    def timing(self, language: str) -> dict:
        return json.loads((self.root / mutants.STATE / mutants.TIMING).read_text())[language]

    def test_a_first_run_tests_guarded_files_first_and_fails_on_their_survivor(self) -> None:
        self.summaries["guarded"] = "MissedMutant"
        for _ in range(2):
            status, output = self.step()
            self.assertEqual(status, 1, output)
            self.assertEqual(self.tested[0], "guarded")
            self.assertIn("BLOCKS rust/guarded.rs:1", output)
        self.assertEqual(self.tested, ["guarded"])

    def test_survivors_elsewhere_and_timeouts_are_listed(self) -> None:
        self.summaries |= {"a": "MissedMutant", "guarded": "Timeout"}
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("survived rust/a.rs:1: a.rs:1:1: replace a with ()", output)
        self.assertIn("timeout rust/guarded.rs:1: guarded.rs:1:1: replace guarded with ()", output)
        self.assertIn("tested 3 in", output)
        self.assertEqual(self.timing("rust")["seconds_per_mutant"], 2)

    def test_a_mutant_cargo_adds_to_the_selection_is_ignored(self) -> None:
        self.unfiltered = ["unselected"]
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("tested 3 in", output)

    def test_later_runs_test_only_what_changed_since(self) -> None:
        self.step()
        self.assertEqual(self.step()[0], 0)
        self.assertEqual(self.tested, [])
        self.write("rust/b.rs", "changed")
        status, output = self.step()
        self.assertEqual((status, self.tested), (0, ["b"]))
        self.assertIn("testing for up to 20 s", output)

    def test_the_second_run_in_a_row_without_a_mutant_fails(self) -> None:
        write_budget(self.root, 1, 0.5)
        self.mutant_seconds = 1000
        for expected in (0, 1):
            status, output = self.step()
            self.assertEqual(status, expected, output)
            self.assertIn("testing for up to 1 s", output)
            self.assertIn("0 mutants tested, no mutant got a verdict in 1 s", output)
        self.assertIn("Run `make mutants-diff` once, or raise first_run", output)
        self.mutant_seconds = 0
        self.assertEqual(self.step()[0], 0)
        self.assertEqual(len(self.tested), 3)

    def test_a_build_that_got_further_is_no_empty_run(self) -> None:
        self.build_seconds = BUILD_LIMIT_SECONDS + 1
        self.finished_crates = 3
        for _ in range(3):
            status, output = self.step()
            self.assertEqual((status, self.tested), (0, []), output)
            self.assertIn("got 3 steps further", output)
        self.finished_crates = 0
        self.assertEqual([self.step()[0], self.step()[0]], [0, 1])

    def test_mutants_that_do_not_compile_are_counted_but_are_no_verdict(self) -> None:
        self.summaries = dict.fromkeys(self.summaries, "Unviable")
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("0 mutants tested, none of the 3 mutants compiles", output)

    def test_the_build_of_the_tests_takes_no_time_from_the_mutants(self) -> None:
        self.build_seconds = BUILD_LIMIT_SECONDS
        self.mutant_seconds = 30
        self.assertEqual(self.step()[0], 0)
        self.assertEqual((self.build_limits, self.tested), ([BUILD_LIMIT_SECONDS], ["guarded"]))

    def test_a_budget_shorter_than_the_unmutated_tests_still_tests_a_mutant(self) -> None:
        self.unmutated_seconds = 163
        self.mutant_seconds = 30
        status, output = self.step()
        self.assertEqual((status, self.tested), (0, ["guarded"]), output)
        self.assertIn("tested 1 in 30 s", output)

    def test_a_partial_run_writes_a_partial_count_record(self) -> None:
        self.mutant_seconds = 30
        with tempfile.TemporaryDirectory() as directory:
            counts_file = Path(directory) / "counts"
            with mock.patch.dict(os.environ, {"BAUKIT_GATE_COUNTS": str(counts_file)}):
                status, output = self.step()
            self.assertEqual(status, 0, output)
            lines = counts_file.read_text().splitlines()
        self.assertIn("partial tested 1, 2 left for the next run", lines)

    def test_a_complete_run_writes_no_partial_count_record(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            counts_file = Path(directory) / "counts"
            with mock.patch.dict(os.environ, {"BAUKIT_GATE_COUNTS": str(counts_file)}):
                status, output = self.step()
            self.assertEqual(status, 0, output)
            lines = counts_file.read_text().splitlines()
        self.assertFalse(any(line.startswith("partial ") for line in lines), lines)

    def miss_in_their_package(self, *names: str) -> None:
        self.packages = [{"name": name, "features": {}} for name in ("demo", "caller")]
        self.summaries |= dict.fromkeys(names, "MissedMutant")

    def test_a_mutant_the_workspace_catches_does_not_survive(self) -> None:
        self.miss_in_their_package("a", "guarded")
        self.caught_by_the_workspace = {"guarded"}
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertEqual(self.tested[-2:], ["guarded in workspace", "a in workspace"])
        self.assertIn("survived rust/a.rs:1", output)
        self.assertNotIn("guarded.rs:1", output)
        self.assertIn("tested 3 in", output)
        self.assertIn("and 2 against the whole workspace", output)

    def test_a_mutant_in_a_guarded_file_that_the_workspace_misses_fails(self) -> None:
        self.miss_in_their_package("guarded")
        status, output = self.step()
        self.assertEqual(status, 1, output)
        self.assertIn("BLOCKS rust/guarded.rs:1", output)

    def test_a_missed_mutant_without_time_left_is_reported_and_waits_for_the_next_run(self) -> None:
        self.miss_in_their_package("guarded")
        self.workspace_seconds = 1000
        waits = "not tested against the workspace, missed by its own package: guarded.rs:1:1"
        for tested in (["guarded", "a", "b"], [], []):
            status, output = self.step()
            self.assertEqual((status, self.tested), (0, tested), output)
            self.assertIn(waits, output)
            self.assertNotIn("survived rust/guarded.rs", output)
        self.workspace_seconds = 0
        status, output = self.step()
        self.assertEqual((status, self.tested), (1, ["guarded in workspace"]), output)
        self.assertIn("BLOCKS rust/guarded.rs:1", output)

    def test_the_typescript_step_mutates_kernel_files_first(self) -> None:
        self.changes = {"demo": {"src/view.ts": [(1, 2)], "src/kernels/fee.ts": [(3, 3)]}}
        for name in self.changes["demo"]:
            self.write(f"typescript/packages/demo/{name}", "export {}\n")
        self.summaries["src/kernels/fee.ts"] = "Survived"
        status, output = self.step("ts-diff")
        self.assertEqual(status, 1, output)
        self.assertEqual(self.tested, ["src/kernels/fee.ts:3-3", "src/view.ts:1-2"])
        self.assertIn("BLOCKS typescript/packages/demo/src/kernels/fee.ts:1", output)
        self.summaries["src/kernels/fee.ts"] = "Killed"
        self.assertEqual(self.step("ts-diff")[0], 0)
        self.assertEqual(self.tested, ["src/kernels/fee.ts:3-3"])

    def test_a_typescript_file_without_a_mutant_counts_as_tested(self) -> None:
        self.changes = {"demo": {"src/index.ts": [(1, 1)], "src/view.ts": [(1, 2)]}}
        for name in self.changes["demo"]:
            self.write(f"typescript/packages/demo/{name}", "export {}\n")
        self.without_mutants = {"src/index.ts"}
        status, output = self.step("ts-diff")
        self.assertEqual(status, 0, output)
        self.assertIn("tested 1 in", output)
        self.assertEqual(self.step("ts-diff")[0], 0)
        self.assertEqual(self.tested, [])

    def test_a_typescript_file_that_was_cut_off_says_how_many_mutants_it_tested(self) -> None:
        self.changes = {"demo": {"src/index.ts": [(1, 1)]}}
        self.write("typescript/packages/demo/src/index.ts", "export {}\n")
        self.build_seconds = 1000
        self.tested_before_the_cut = 3
        for _ in range(3):
            status, output = self.step("ts-diff")
            self.assertEqual(status, 0, output)
            self.assertIn("tested 3 in", output)
            self.assertIn("1 files left in changed lines", output)
        self.tested_before_the_cut = 0
        self.assertIn("0 mutants tested", self.step("ts-diff")[1])


class RemoteSettingsTest(unittest.TestCase):
    def test_every_setting_of_the_step_goes_with_it_to_another_host(self) -> None:
        gate = (mutants.ROOT / "scripts/ci-gate.sh").read_text()
        step = gate.partition("\nstep_mutants() {\n")[2].partition("\n}\n")[0]
        read = set(re.findall(r"BAUKIT_MUTANTS_\w+", step))
        settings = tomllib.loads((mutants.ROOT / mutants.SETTINGS).read_text())
        self.assertEqual(set(settings["gate"]["remote"]["mutants"]["environment"]), read)


class StrykerSandboxTest(unittest.TestCase):
    """Package tests read `../../../../fixtures` and the shared vitest and TypeScript settings."""

    def test_relative_paths_out_of_a_package_also_hold_in_its_sandbox(self) -> None:
        package = mutants.ROOT / mutants.PACKAGES / "events"
        configuration = mutants.ROOT / mutants.TYPESCRIPT / "stryker.config.json"
        settings = json.loads(configuration.read_text())
        sandbox = Path(os.path.normpath(package / settings["tempDirName"] / "sandbox"))
        outside = Path("..", "..")
        self.assertEqual((sandbox / outside).resolve(), (package / outside).resolve())
        self.assertTrue((sandbox / settings["vitest"]["configFile"]).resolve().is_file())


class CleanCheckoutTest(unittest.TestCase):
    def test_a_full_run_stores_its_timing_in_a_clean_checkout(self) -> None:
        cargo = """#!/bin/sh
case "$*" in
  metadata*) echo '{"packages": []}'; exit ;;
  *--list*) echo '[{"package": "demo"}]'; exit ;;
  nextest*) echo '        PASS [   0.010s] (1/1) demo fails'; exit ;;
esac
[ -d "$BAUKIT_TOOLS_DIR/bin" ] || exit 4
while [ "$1" != --output ]; do shift; done
mkdir "$2" || exit 1
mkdir "$2/mutants.out"
echo '{"outcomes": [{"scenario": {"Mutant": {"name": "a", "file": "src/lib.rs"}},
"summary": "CaughtMutant", "log_path": "a.log", "phase_results": [{"duration": 2,
"process_status": {"Failure": 100}, "argv": ["cargo", "nextest", "run"]}]}]}' \\
  > "$2/mutants.out/outcomes.json"
echo '        FAIL [   0.010s] (1/1) demo fails' > "$2/mutants.out/a.log"
"""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "checkout"
            binaries = Path(directory) / "bin"
            binaries.mkdir()
            (binaries / "cargo").write_text(cargo)
            (binaries / "cargo").chmod(0o755)
            (root / "cli").mkdir(parents=True)
            (root / "cli" / "Cargo.toml").write_text("[workspace]\n")
            (root / ".gitignore").write_text("target/\n")
            (root / "scripts").mkdir()
            (root / "scripts" / "install-deploy-tools.sh").write_text(
                'mkdir -p "$BAUKIT_TOOLS_DIR/bin"\n'
            )
            write_budget(root, 300, 60)
            mutants.run_process(["git", "init", "-q", str(root)], check=True)
            path = f"{binaries}{os.pathsep}{os.environ['PATH']}"
            with (
                mock.patch.object(mutants, "ROOT", root),
                mock.patch.object(mutants, "survivors", return_value=0),
                mock.patch.dict(
                    os.environ, {"PATH": path, "BAUKIT_TOOLS_DIR": str(root / "tools")}
                ),
            ):
                status = mutants.main(["rust-full", "--workspace", "cli"])
            self.assertEqual(status, 0)
            timing = mutants.load_timing(root / mutants.STATE)
        self.assertEqual(timing["rust"]["seconds_per_mutant"], 2)


class CopyTest(unittest.TestCase):
    def test_the_copy_keeps_links_and_modes_and_rewrites_only_what_changed(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root, copy = Path(directory, "checkout"), Path(directory, "copy")
            root.mkdir()
            mutants.run_process(["git", "init", "-q", str(root)], check=True)
            (root / "guide.md").write_text("text")
            (root / "script.sh").write_text("#!/bin/sh\n")
            (root / "script.sh").chmod(0o755)
            (root / "link.md").symlink_to("guide.md")
            (root / "gone.md").write_text("text")
            with mock.patch.object(mutants, "ROOT", root):
                mutants.sync_copy(copy)
                self.assertEqual((copy / "link.md").readlink(), Path("guide.md"))
                self.assertTrue(os.access(copy / "script.sh", os.X_OK))
                kept = (copy / "guide.md").stat().st_mtime_ns
                (root / "gone.md").unlink()
                (root / "script.sh").write_text("#!/bin/sh\ntrue\n")
                mutants.sync_copy(copy)
            self.assertEqual((copy / "guide.md").stat().st_mtime_ns, kept)
            self.assertEqual((copy / "script.sh").read_text(), "#!/bin/sh\ntrue\n")
            self.assertFalse((copy / "gone.md").exists())

    def test_a_listed_file_that_another_step_removes_is_left_out(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root, copy = Path(directory, "checkout"), Path(directory, "copy")
            root.mkdir()
            mutants.run_process(["git", "init", "-q", str(root)], check=True)
            (root / "guide.md").write_text("text")
            (root / "temporary.ts").write_text("")
            removed = root / "temporary.ts"

            def list_then_remove(path: Path) -> bool:
                listed = path.is_file()
                if path == removed:
                    path.unlink()
                return listed

            with (
                mock.patch.object(mutants, "ROOT", root),
                mock.patch.object(mutants, "is_file_or_link", list_then_remove),
            ):
                mutants.sync_copy(copy)
            self.assertEqual([path.name for path in copy.iterdir()], ["guide.md"])


def running(pid: str) -> bool:
    command = ["ps", "-o", "stat=", "-p", pid]
    listing = mutants.run_process(command, capture_output=True, text=True)
    return listing.stdout.strip()[:1] not in ("", "Z")


class DeadlineTest(unittest.TestCase):
    def test_stopping_a_process_group_leaves_no_child(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            pid_file = Path(directory) / "pid"
            script = (
                f"trap '' INT; sleep 60 & echo $! > {pid_file}.new; "
                f"mv {pid_file}.new {pid_file}; wait"
            )
            with (
                mock.patch.object(mutants, "STOP_GRACE_SECONDS", 0.5),
                mutants.running_process(["sh", "-c", script], start_new_session=True) as process,
            ):
                while not pid_file.exists():
                    time.sleep(0.01)
                self.assertIsNone(mutants.wait_until(process, time.monotonic()))
            child = pid_file.read_text().strip()
            gives_up = time.monotonic() + KILL_SECONDS
            while (alive := running(child)) and time.monotonic() < gives_up:
                time.sleep(0.05)
            self.assertFalse(alive)

    def test_a_stopped_stryker_run_leaves_no_sandbox(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            sandbox = root / mutants.STRYKER_SANDBOXES / "sandbox-1"
            sandbox.mkdir(parents=True)
            (root / mutants.TYPESCRIPT).mkdir(exist_ok=True)
            program = root / "bin/corepack"
            program.parent.mkdir()
            program.write_text("#!/bin/sh\nexec sleep 60\n")
            program.chmod(0o755)
            with (
                mock.patch.object(mutants, "ROOT", root),
                mock.patch.object(mutants, "install_stryker"),
                mock.patch.dict(os.environ, PATH=f"{program.parent}:/usr/bin:/bin"),
            ):
                self.assertIsNone(mutants.run_turbo_mutate(["demo"], [], time.monotonic()))
            self.assertFalse(sandbox.exists())


class TimingTest(unittest.TestCase):
    def test_averages_the_phase_time_of_mutants_and_skips_the_baseline(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "outcomes.json"
            phases = [{"duration": 1.5}, {"duration": 2.5}]
            outcomes = [
                {"scenario": "Baseline", "phase_results": [{"duration": 100}]},
                {"scenario": {"Mutant": {}}, "phase_results": phases},
                {"scenario": {"Mutant": {}}, "phase_results": [{"duration": 2}]},
            ]
            path.write_text(json.dumps({"outcomes": outcomes}))
            self.assertEqual(mutants.seconds_per_mutant([path]), (3.0, 2))


class NodeModulesTest(unittest.TestCase):
    def test_the_copy_links_installed_node_modules_and_keeps_them_on_the_next_sync(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory, "repo")
            (root / "web/node_modules/tool").mkdir(parents=True)
            (root / "web/node_modules/tool/index.js").write_text("ok")
            (root / "web/package.json").write_text("{}")
            (root / ".gitignore").write_text("node_modules/\n")
            run_process(["git", "init", "-q"], cwd=root, check=True)
            tree = Path(directory, "tree")
            with mock.patch.object(mutants, "ROOT", root):
                mutants.sync_copy(tree)
                mutants.sync_copy(tree)
            self.assertEqual((tree / "web/node_modules/tool/index.js").read_text(), "ok")
            self.assertTrue((root / "web/node_modules/tool/index.js").exists())


class WorkspaceTargetAndTsFullTest(unittest.TestCase):
    def test_workspace_target_flag_reuses_target_for_single_shard_and_diff(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            diff_run = mutants.CargoRun("rust", "demo", "diff", root / "out", [])
            shard1 = mutants.CargoRun("rust", "demo", "shard-1", root / "out", [])
            shard2 = mutants.CargoRun("rust", "demo", "shard-2", root / "out", [])
            with (
                mock.patch.object(mutants, "ROOT", root),
                mock.patch.dict(os.environ, {mutants.WORKSPACE_TARGET_VARIABLE: "1"}, clear=False),
            ):
                self.assertEqual(mutants.cargo_target_dir(diff_run), root / "rust/target")
                self.assertEqual(mutants.cargo_target_dir(shard1), root / "rust/target")
                self.assertEqual(mutants.cargo_target_dir(shard2), shard2.copy.with_name("build"))

    def test_ts_full_is_incremental_by_default_supports_sharding_and_preserves_timing(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            packages = ["a-pkg", "b-pkg", "c-pkg", "d-pkg"]
            for pkg in packages:
                pkg_dir = root / mutants.PACKAGES / pkg
                (pkg_dir / "src").mkdir(parents=True)
                (pkg_dir / "src/index.ts").write_text("export const x = 1;\n")
                (pkg_dir / "reports/mutation").mkdir(parents=True)
            calls: list[tuple[list[str], list[str]]] = []
            result = json.dumps({"files": {"src/index.ts": {"mutants": [{"status": "Killed"}]}}})

            def fake_turbo(pkgs: list[str], args: list[str], _deadline: float) -> int:
                calls.append((pkgs, args))
                for pkg in pkgs:
                    mutants.stryker_report(pkg).write_text(result)
                return 0

            with (
                mock.patch.object(mutants, "ROOT", root),
                mock.patch.object(mutants, "mutated_packages", lambda: packages),
                mock.patch.object(mutants, "run_turbo_mutate", fake_turbo),
                mock.patch.object(mutants, "survivors", return_value=0),
            ):
                self.assertEqual(mutants.main(["ts-full", "--shard", "1/2"]), 0)
                self.assertEqual(calls[-1], (["a-pkg", "c-pkg"], []))
                self.assertIn("ts", mutants.load_timing(root / mutants.STATE))

                (root / mutants.STATE / mutants.TIMING).unlink()
                (root / mutants.PACKAGES / "a-pkg/reports/stryker-incremental.json").write_text(
                    result
                )
                self.assertEqual(mutants.main(["ts-full", "--shard", "1/2"]), 0)
                self.assertEqual(calls[-1], (["a-pkg", "c-pkg"], []))
                self.assertNotIn("ts", mutants.load_timing(root / mutants.STATE))

                self.assertEqual(mutants.main(["ts-full", "--shard", "2/2", "--force"]), 0)
                self.assertEqual(calls[-1], (["b-pkg", "d-pkg"], ["--force"]))
                self.assertIn("ts", mutants.load_timing(root / mutants.STATE))

    def test_shard_ts_packages_balances_unequal_packages_by_source_lines(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            sizes = {"alpha": 100, "beta": 90, "gamma": 20, "delta": 15}
            for pkg, count in sizes.items():
                src = root / mutants.PACKAGES / pkg / "src"
                src.mkdir(parents=True)
                (src / "index.ts").write_text(
                    "".join(f"export const v{i} = {i};\n" for i in range(count))
                )
            with mock.patch.object(mutants, "ROOT", root):
                shard1 = mutants.shard_ts_packages(sorted(sizes), 1, 2)
                shard2 = mutants.shard_ts_packages(sorted(sizes), 2, 2)
                self.assertEqual(shard1, ["alpha", "delta"])
                self.assertEqual(shard2, ["beta", "gamma"])


if __name__ == "__main__":
    unittest.main()
