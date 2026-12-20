#!/usr/bin/env python3

import importlib.util
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
import unittest.mock
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))
SPEC = importlib.util.spec_from_file_location("mutants", Path(__file__).with_name("mutants.py"))
mutants = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = mutants
SPEC.loader.exec_module(mutants)


def outcome(summary: str, file: str, line: int = 3, seconds: float = 2.0) -> dict:
    return {
        "summary": summary,
        "scenario": {
            "Mutant": {"file": file, "name": f"mutant in {file}", "span": {"start": {"line": line}}}
        },
        "phase_results": [{"duration": seconds}],
    }


class BudgetTest(unittest.TestCase):
    def test_estimate_over_budget_defers_and_under_runs(self) -> None:
        timing = {"seconds_per_mutant": 20.0}
        self.assertIn("over 60 s", mutants.deferral(4, mutants.estimate_seconds(4, timing), 60))
        self.assertIsNone(mutants.deferral(3, mutants.estimate_seconds(3, timing), 60))

    def test_seconds_per_mutant_skips_the_baseline(self) -> None:
        outcomes = {
            "outcomes": [
                {"scenario": "Baseline", "phase_results": [{"duration": 100}]},
                outcome("CaughtMutant", "a.rs", seconds=4),
                outcome("MissedMutant", "a.rs", seconds=2),
            ]
        }
        self.assertEqual(mutants.seconds_per_mutant(outcomes), (3.0, 2))


class SurvivorPolicyTest(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)

    def write(self, relative: str, text: str) -> None:
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def test_survivor_in_a_kernel_fails(self) -> None:
        self.write("backend/crates/app-domain/src/kernels/fees.rs", "pub fn fee() {}\n")
        outcomes = {"outcomes": [outcome("MissedMutant", "crates/app-domain/src/kernels/fees.rs")]}
        self.assertEqual(mutants.report(outcomes, self.root), 1)

    def test_survivor_in_a_file_with_a_kani_proof_fails(self) -> None:
        self.write("backend/crates/app-domain/src/limits.rs", "#[kani::proof]\nfn check() {}\n")
        outcomes = {"outcomes": [outcome("MissedMutant", "crates/app-domain/src/limits.rs")]}
        self.assertEqual(mutants.report(outcomes, self.root), 1)

    def test_other_survivors_and_timeouts_pass(self) -> None:
        self.write("backend/crates/app-api/src/routes.rs", "pub fn route() {}\n")
        outcomes = {
            "outcomes": [
                outcome("MissedMutant", "crates/app-api/src/routes.rs"),
                outcome("Timeout", "crates/app-domain/src/kernels/fees.rs"),
            ]
        }
        self.assertEqual(
            [survivor.path for survivor in mutants.survivors(outcomes)],
            ["backend/crates/app-api/src/routes.rs"],
        )
        self.assertEqual(mutants.report(outcomes, self.root), 0)


class SelectionPatchTest(unittest.TestCase):
    def test_the_patch_adds_the_first_line_of_each_mutant_once(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory)
            (workspace / "src").mkdir()
            (workspace / "src/a.rs").write_text("one\ntwo\nthree\n")
            (workspace / "src/b.rs").write_text("only\n")
            batch = [
                mutants.Candidate(name, "app", file, line, name, mutants.Rank.CHANGE)
                for name, file, line in (
                    ("a3", "src/a.rs", 3),
                    ("a2", "src/a.rs", 2),
                    ("a2-again", "src/a.rs", 2),
                    ("b1", "src/b.rs", 1),
                )
            ]
            self.assertEqual(
                mutants.selection_patch(batch, workspace),
                "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,0 +2,1 @@\n+two\n@@ -1,0 +3,1 @@\n+three\n"
                "--- a/src/b.rs\n+++ b/src/b.rs\n@@ -0,0 +1,1 @@\n+only\n",
            )


class NodeModulesTest(unittest.TestCase):
    def test_the_copy_links_installed_node_modules_and_keeps_them_on_the_next_sync(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory, "repo")
            (root / "web/node_modules/tool").mkdir(parents=True)
            (root / "web/node_modules/tool/index.js").write_text("ok")
            (root / "web/package.json").write_text("{}")
            (root / ".gitignore").write_text("node_modules/\n")
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            tree = Path(directory, "tree")
            with unittest.mock.patch.object(mutants, "ROOT", root):
                mutants.copy_repository(tree)
                mutants.copy_repository(tree)
            self.assertEqual((tree / "web/node_modules/tool/index.js").read_text(), "ok")
            self.assertTrue((root / "web/node_modules/tool/index.js").exists())


FAKE_CARGO = """#!INTERPRETER
import json, os, re, signal, subprocess, sys, time
from pathlib import Path

plan = json.loads(Path(os.environ["FAKE_PLAN"]).read_text())
arguments = sys.argv[1:]
if arguments == ["mutants", "--version"]:
    sys.exit(0)


def mutant(entry):
    return {
        "name": entry["name"],
        "file": entry["file"],
        "package": entry["file"].split("/")[1],
        "span": {"start": {"line": 3} },
    }


def selected(entry):
    if "--in-diff" not in arguments:
        return True
    patch = Path(arguments[arguments.index("--in-diff") + 1])
    if patch.name != "batch.diff":
        return entry["changed"]
    added, name = set(), None
    for line in patch.read_text().splitlines():
        if line.startswith("+++ b/"):
            name = line[len("+++ b/"):]
        elif line.startswith("@@"):
            added.add((name, int(line.split("+")[1].split(",")[0])))
    return (entry["file"], 3) in added


if "--list" in arguments:
    print(json.dumps([mutant(entry) for entry in plan["mutants"] if selected(entry)]))
    sys.exit(0)

signal.signal(signal.SIGINT, lambda *_: sys.exit(70))
parent = os.getppid()
with open(os.environ["FAKE_CALLS"], "a") as calls:
    calls.write("start\\n")
with open(os.environ["FAKE_SERVER"], "a") as server:
    server.write("tests with " + os.environ.get("BAUKIT_TEST_POSTGRES_SERVER_URL", "none") + "\\n")
    if fixture := os.environ.get("FIXTURE_URL"):
        server.write("fixture at " + fixture + "\\n")
if counts := os.environ.get("BAUKIT_GATE_COUNTS"):
    with open(counts, "a") as output:
        output.write("checked 100 tests of a gate script\\n")
built = Path(os.environ["CARGO_TARGET_DIR"], "steps")
built.parent.mkdir(parents=True, exist_ok=True)
done = int(built.read_text()) if built.exists() else 0
while done < plan["build_steps"]:
    time.sleep(0.2)
    done += 1
    built.write_text(str(done))
output = Path(arguments[arguments.index("--output") + 1], "mutants.out")
output.mkdir(parents=True)
outcomes = []
with open(os.environ["FAKE_BASELINES"], "a") as baselines:
    if "--baseline=skip" in arguments:
        baselines.write("skip --timeout " + arguments[arguments.index("--timeout") + 1] + "\\n")
    else:
        log = output / "log"
        log.mkdir()
        (log / "baseline.log").write_text(
            "*** baseline\\n*** cargo nextest run --no-run\\n*** result: Success\\n"
            "*** cargo nextest run\\n"
        )
        time.sleep(plan.get("baseline_seconds", 0))
        with open(log / "baseline.log", "a") as ended:
            ended.write("*** result: Success\\n")
        baselines.write("run\\n")
        phases = [
            {"phase": "Build", "duration": 0.5},
            {"phase": "Test", "duration": plan.get("baseline_test_seconds", 1)},
        ]
        outcomes.append({"scenario": "Baseline", "summary": "Success", "phase_results": phases})
        (output / "outcomes.json").write_text(json.dumps({"outcomes": outcomes}))
patterns = [arguments[i + 1] for i, part in enumerate(arguments) if part == "--re"]
for entry in plan["mutants"]:
    if patterns and not any(re.search(pattern, entry["name"]) for pattern in patterns):
        continue
    if not selected(entry):
        continue
    if plan.get("cargo_tests"):
        subprocess.run([os.environ["CARGO"], "nextest", "run"], check=True)
    ends = time.monotonic() + entry.get("seconds", 0)
    while time.monotonic() < ends and os.getppid() == parent:
        time.sleep(0.05)
    if os.getppid() != parent:
        with open(os.environ["FAKE_CALLS"], "a") as calls:
            calls.write("orphaned\\n")
        sys.exit(70)
    with open(os.environ["FAKE_CALLS"], "a") as calls:
        calls.write(entry["name"] + "\\n")
    outcomes.append(
        {
            "scenario": {"Mutant": mutant(entry)},
            "summary": entry["summary"],
            "phase_results": [{"duration": 2}],
        }
    )
    (output / "outcomes.json").write_text(json.dumps({"outcomes": outcomes}))
sys.exit(0)
"""
FAKE_TEST_CARGO = """#!INTERPRETER
import json, os, sys

with open(os.environ["FAKE_DOCKER_LOG"], "a") as log:
    log.write("cargo " + " ".join(sys.argv[1:]) + "\\n")
path = os.environ["FAKE_DOCKER"]
state = json.load(open(path))
state["containers"] += state.pop("left_by_tests", [])
json.dump(state, open(path, "w"))
"""
FAKE_DOCKER = """#!INTERPRETER
import json, os, sys

path = os.environ["FAKE_DOCKER"]
state = json.load(open(path))
arguments = sys.argv[1:]
with open(os.environ["FAKE_DOCKER_LOG"], "a") as log:
    log.write("docker " + " ".join(arguments) + "\\n")


def users(name):
    return {c["Id"]: {} for c in state["containers"] if name in c["Networks"]}


if arguments[:2] == ["ps", "--all"]:
    print("\\n".join(c["Id"] for c in state["containers"]))
elif arguments[0] == "inspect":
    found = [c for c in state["containers"] if c["Id"] in arguments[1:]]
    print(json.dumps([
        {"Id": c["Id"], "Config": {"Labels": c["Labels"]}, "NetworkSettings": {"Networks": {n: {} for n in c["Networks"]}}}
        for c in found
    ]))
elif arguments[0] == "rm":
    state["containers"] = [c for c in state["containers"] if c["Id"] != arguments[-1]]
elif arguments[:2] == ["network", "inspect"]:
    found = [n for n in state["networks"] if n["Name"] in arguments[2:]]
    print(json.dumps([dict(n, Containers=users(n["Name"])) for n in found]))
elif arguments[:2] == ["network", "rm"]:
    state["networks"] = [n for n in state["networks"] if n["Id"] != arguments[-1]]
json.dump(state, open(path, "w"))
"""
SERVER_URL = "postgres://server"
FAKE_GATE = f"""#!/bin/sh
[ "$*" = --test-postgres ] || exit 2
trap 'echo removed >> "$FAKE_SERVER"' EXIT
trap 'exit 143' TERM
echo started >> "$FAKE_SERVER"
[ ! -f server-hangs ] || cat >/dev/null
echo {SERVER_URL}
cat >/dev/null
"""
KERNEL = "crates/app-domain/src/kernels/fees.rs"
ROUTES = "crates/app-api/src/routes.rs"


def planned(
    name: str,
    file: str = ROUTES,
    summary: str = "CaughtMutant",
    *,
    changed: bool = False,
    seconds=0,
) -> dict:
    return {
        "name": f"{file}:3:5: replace {name} -> u64 with a.b(1)",
        "file": file,
        "summary": summary,
        "changed": changed,
        "seconds": seconds,
    }


class DiffStepTest(unittest.TestCase):
    """Runs the script in a product repository against a cargo that follows a plan."""

    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.base = Path(directory.name)
        self.root = self.base / "product"
        self.logs = self.base / "logs"
        self.logs.mkdir()
        scripts = self.root / "scripts"
        scripts.mkdir(parents=True)
        shutil.copy(mutants.__file__, scripts / "mutants.py")
        for helper in ("process_runner.py", "step_count.py"):
            shutil.copy(Path(sys.modules["process_runner"].__file__).with_name(helper), scripts)
        for helper in ("shared_postgres", "mutants_cargo"):
            shutil.copy(sys.modules[helper].__file__, scripts)
        (scripts / "quality-gate.sh").write_text(FAKE_GATE)
        for name in (KERNEL, ROUTES):
            source = self.root / "backend" / name
            source.parent.mkdir(parents=True)
            source.write_text("\n\npub fn f() {}\n")
        (self.root / ".gitignore").write_text(".mutants/\n__pycache__/\n")
        self.budget(30, 30)
        cargo = self.base / "bin/cargo-mutants"
        cargo.parent.mkdir()
        cargo.write_text(FAKE_CARGO.replace("INTERPRETER", sys.executable))
        cargo.chmod(0o755)
        for name, script in (("cargo", FAKE_TEST_CARGO), ("docker", FAKE_DOCKER)):
            (cargo.parent / name).write_text(script.replace("INTERPRETER", sys.executable))
            (cargo.parent / name).chmod(0o755)
        self.docker({"containers": [], "networks": []})
        self.environment = {
            "PATH": f"{cargo.parent}:{os.environ['PATH']}",
            "HOME": str(self.base),
            "FAKE_PLAN": str(self.base / "plan.json"),
            "FAKE_CALLS": str(self.base / "calls"),
            "FAKE_SERVER": str(self.base / "server"),
            "FAKE_BASELINES": str(self.base / "baselines"),
            "FAKE_DOCKER": str(self.base / "docker.json"),
            "FAKE_DOCKER_LOG": str(self.base / "docker.log"),
            "PYTHONDONTWRITEBYTECODE": "1",
            "BAUKIT_GATE_LOG_DIR": str(self.logs),
        }
        self.git("init", "-q")
        self.git("add", "-A")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "a")

    def git(self, *arguments: str) -> None:
        subprocess.run(["git", *arguments], cwd=self.root, check=True, env=self.environment)

    def docker(self, state: dict) -> None:
        (self.base / "docker.json").write_text(json.dumps(state))

    def docker_calls(self) -> list[str]:
        path = self.base / "docker.log"
        return path.read_text().splitlines() if path.exists() else []

    def budget(self, first_run: int, later: int) -> None:
        (self.root / "baukit.toml").write_text(
            f"[quality.mutants_budget_seconds]\nfirst_run = {first_run}\nlater = {later}\n"
        )

    def plan(self, *entries: dict, build_steps: int = 0, **baseline: float) -> None:
        plan = {"mutants": entries, "build_steps": build_steps, **baseline}
        (self.base / "plan.json").write_text(json.dumps(plan))

    def start(self, *arguments: str) -> subprocess.Popen:
        (self.base / "calls").write_text("")
        return subprocess.Popen(
            [sys.executable, "scripts/mutants.py", "diff", "--base", "HEAD", *arguments],
            cwd=self.root,
            env=self.environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )

    def step(self, *arguments: str) -> tuple[int, str]:
        with self.start(*arguments) as process:
            output, _ = process.communicate(timeout=120)
        return process.returncode, output

    def calls(self) -> list[str]:
        return (self.base / "calls").read_text().splitlines()

    def mutated(self) -> list[str]:
        return [line.split()[2] for line in self.calls() if line != "start"]

    def baselines(self) -> list[str]:
        path = self.base / "baselines"
        lines = path.read_text().splitlines() if path.exists() else []
        path.unlink(missing_ok=True)
        return lines

    def server(self) -> list[str]:
        path = self.base / "server"
        return path.read_text().splitlines() if path.exists() else []

    def timing(self) -> dict:
        return json.loads((self.root / ".mutants/timing.json").read_text())

    def not_stored(self) -> bool:
        return (self.logs / "mutants.no-store").exists()

    def test_a_gate_script_that_the_tests_run_does_not_count_for_the_step(self) -> None:
        counts = self.base / "counts"
        self.environment["BAUKIT_GATE_COUNTS"] = str(counts)
        self.plan(planned("caught", changed=True))
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("checked 1 mutants\n", counts.read_text())
        self.assertNotIn("gate script", counts.read_text())

    def test_a_first_run_fails_on_a_survivor_in_a_kernel(self) -> None:
        self.plan(planned("caught"), planned("fee", KERNEL, "MissedMutant"))
        status, output = self.step()
        self.assertEqual(status, 1, output)
        self.assertIn(f"BLOCKS backend/{KERNEL}:3:", output)
        self.assertIn("tested 2 in", output)

    def test_a_kernel_survivor_fails_every_run_until_a_test_kills_it(self) -> None:
        self.plan(planned("fee", KERNEL, "MissedMutant", changed=True))
        self.assertEqual([self.step()[0], self.step()[0]], [1, 1])
        self.plan(planned("fee", KERNEL, changed=True))
        self.assertEqual(self.step()[0], 0)

    def test_survivors_elsewhere_and_timeouts_are_listed_by_name(self) -> None:
        self.plan(planned("route", summary="MissedMutant"), planned("slow", KERNEL, "Timeout"))
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn(f"survived backend/{ROUTES}:3: {ROUTES}:3:5: replace route", output)
        self.assertIn(f"timeout backend/{KERNEL}:3: {KERNEL}:3:5: replace slow", output)
        self.assertIn("1 survived, 0 in kernel or proof files, 1 timed out", output)

    def test_changed_kernel_lines_go_first_then_changed_lines_then_the_rest(self) -> None:
        self.plan(
            planned("rest"),
            planned("kernel_rest", KERNEL),
            planned("changed", changed=True),
            planned("kernel_changed", KERNEL, changed=True),
        )
        self.assertEqual(self.step()[0], 0)
        self.assertEqual(self.mutated(), ["kernel_changed", "changed", "rest", "kernel_rest"])

    def test_runs_stop_at_the_budget_and_continue_until_every_mutant_was_tested(self) -> None:
        self.budget(3, 3)
        names = ["a", "b", "c", "d"]
        self.plan(*(planned(name, seconds=1) for name in names))
        seen: list[str] = []
        while len(seen) < len(names):
            status, output = self.step()
            self.assertEqual(status, 0, output)
            self.assertTrue(self.mutated(), output)
            seen += self.mutated()
            self.assertIn(f"{len(names) - len(seen)} left", output)
        self.assertEqual(seen, names)
        self.assertEqual(self.timing()["seconds_per_mutant"], 2)
        self.step()
        self.assertEqual(self.mutated()[0], "a")

    def test_a_changed_file_is_tested_again(self) -> None:
        self.plan(planned("a"), planned("fee", KERNEL))
        self.step()
        (self.root / "backend" / KERNEL).write_text("\n\npub fn f() { g() }\n")
        self.step()
        self.assertEqual(self.mutated(), ["fee"])

    def test_the_first_run_budget_lasts_until_a_mutant_was_tested(self) -> None:
        self.budget(2, 1)
        self.plan(planned("a"), build_steps=15)
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("testing for up to 2 s", output)
        last = output.splitlines()[-1]
        self.assertRegex(last, r"0 mutants tested, the first mutant not finished after \d+ s$")
        self.assertTrue(self.not_stored())
        self.assertFalse((self.root / ".mutants/timing.json").exists())
        status, output = self.step()
        self.assertIn("testing for up to 2 s", output)
        self.assertEqual((status, self.mutated()), (0, ["a"]), output)
        self.assertIn("testing for up to 1 s", self.step()[1])

    def test_runs_that_end_in_the_build_pass_and_keep_the_first_run_budget(self) -> None:
        self.budget(2, 1)
        self.plan(planned("a"), build_steps=1000)
        for _ in range(3):
            status, output = self.step()
            self.assertEqual(status, 0, output)
            self.assertIn("testing for up to 2 s", output)
            self.assertRegex(
                output.splitlines()[-1], r"0 mutants tested, the first mutant not finished"
            )
            self.assertTrue(self.not_stored())

    def test_an_interrupted_run_keeps_what_it_measured(self) -> None:
        self.plan(planned("a"), planned("b", seconds=60))
        with self.start() as process:
            deadline = time.monotonic() + 60
            while not self.mutated() and time.monotonic() < deadline:
                time.sleep(0.05)
            time.sleep(0.2)
            process.send_signal(signal.SIGTERM)
            process.communicate(timeout=60)
        self.assertEqual(process.returncode, mutants.INTERRUPTED_EXIT)
        self.assertEqual(self.timing()["mutants"], 1)
        self.plan(planned("a"), planned("b"))
        self.step()
        self.assertEqual(self.mutated(), ["b"])

    def test_the_timing_of_a_full_run_keeps_the_estimate(self) -> None:
        state = self.root / ".mutants"
        state.mkdir()
        self.plan(planned("rest"), planned("changed", changed=True))
        for seconds, tested in ((31, []), (29, ["changed"])):
            with self.subTest(seconds=seconds):
                timing = {"seconds_per_mutant": seconds, "mutants": 9}
                (state / "timing.json").write_text(json.dumps(timing))
                status, output = self.step()
                self.assertEqual((status, self.mutated()), (0, tested), output)
                self.assertEqual("deferred to nightly" in output, not tested)
                self.assertEqual(self.timing(), timing)

    def test_the_batches_of_a_run_share_one_server(self) -> None:
        self.plan(planned("route", changed=True), planned("fee", KERNEL))
        self.assertEqual(self.step()[0], 0)
        tests = f"tests with {SERVER_URL}"
        self.assertEqual(self.server(), ["started", tests, tests, "removed"])

    def test_a_run_that_tests_nothing_starts_no_server(self) -> None:
        self.plan(planned("rest"))
        self.assertEqual(self.step("--no-budget")[0], 0)
        self.assertEqual(self.server(), [])

    def test_the_server_start_counts_against_the_budget(self) -> None:
        self.budget(1, 1)
        (self.root / "server-hangs").touch()
        self.plan(planned("a"))
        status, output = self.step()
        self.assertEqual((status, self.server()), (0, ["started", "removed"]), output)
        self.assertIn("PostgreSQL server was not ready in time", output)
        self.assertIn("0 mutants tested", output.splitlines()[-1])

    def test_a_server_that_does_not_start_fails_the_run(self) -> None:
        (self.root / "scripts/quality-gate.sh").write_text("exit 1\n")
        self.plan(planned("a"))
        status, output = self.step()
        self.assertEqual((status, self.mutated()), (1, []), output)
        self.assertIn("the shared PostgreSQL server did not start", output)

    def test_a_stopped_or_killed_run_removes_the_server(self) -> None:
        self.plan(planned("slow", seconds=60))
        for stop in (signal.SIGTERM, signal.SIGKILL):
            with self.subTest(stop.name):
                (self.base / "server").unlink(missing_ok=True)
                with self.start() as process:
                    self.wait_for(lambda: len(self.server()) == 2)
                    process.send_signal(stop)
                    process.wait(60)
                self.wait_for(lambda: self.server()[-1] == "removed")
                if stop is signal.SIGKILL:
                    self.wait_for(lambda: "orphaned" in self.calls())

    def test_a_product_without_the_strict_gate_gets_no_shared_server(self) -> None:
        (self.root / "scripts/quality-gate.sh").unlink()
        self.plan(planned("a"))
        self.assertEqual(self.step()[0], 0)
        self.assertEqual(self.server(), ["tests with none"])

    def wait_for(self, condition) -> None:
        gives_up = time.monotonic() + 60
        while not condition():
            self.assertLess(time.monotonic(), gives_up, "condition not met in time")
            time.sleep(0.05)

    def test_budgeted_runs_skip_the_unmutated_tests_and_time_out_within_half_of_first_run(
        self,
    ) -> None:
        settings = self.root / "backend/.cargo/mutants.toml"
        settings.parent.mkdir(parents=True)
        settings.write_text("timeout_multiplier = 3.0\n")
        self.budget(60, 60)
        self.plan(planned("route", changed=True), planned("fee", KERNEL), baseline_test_seconds=8.2)
        self.assertEqual(self.step()[0], 0)
        self.assertEqual(self.baselines(), ["skip --timeout 30", "skip --timeout 30"])
        self.assertEqual(self.step("--no-budget")[0], 0)
        self.assertEqual(self.baselines(), ["run"])
        self.step()
        self.assertEqual(self.baselines(), ["skip --timeout 25", "skip --timeout 25"])
        self.plan(planned("route", changed=True), baseline_test_seconds=40)
        self.step("--no-budget")
        self.baselines()
        self.step()
        self.assertEqual(self.baselines(), ["skip --timeout 30"])
        settings.unlink()
        self.plan(planned("route", changed=True), baseline_test_seconds=2)
        self.step("--no-budget")
        self.baselines()
        self.step()
        self.assertEqual(self.baselines(), ["skip --timeout 20"])

    def test_slow_unmutated_tests_take_none_of_the_budget(self) -> None:
        self.budget(3, 3)
        self.plan(planned("a", changed=True), baseline_seconds=60)
        status, output = self.step()
        self.assertEqual((status, self.mutated()), (0, ["a"]), output)
        self.assertEqual(self.baselines(), ["skip --timeout 20"])

    def test_a_stored_unfinished_bound_of_an_earlier_version_does_not_defer(self) -> None:
        state = self.root / ".mutants"
        state.mkdir()
        (state / "baseline.json").write_text(json.dumps({"unfinished_within_seconds": 300}))
        self.budget(300, 60)
        self.plan(planned("a", changed=True))
        status, output = self.step()
        self.assertEqual((status, self.mutated()), (0, ["a"]), output)
        self.assertEqual(self.baselines(), ["skip --timeout 150"])

    def test_unmutated_tests_timed_without_a_budget_over_first_run_defer(self) -> None:
        self.plan(planned("a", changed=True), baseline_test_seconds=40)
        self.assertEqual(self.step("--no-budget")[0], 0)
        self.budget(30, 30)
        self.plan(planned("b", changed=True))
        status, output = self.step()
        self.assertEqual((status, self.calls()), (0, []), output)
        self.assertIn("the unmutated tests take 40 s, more than the first_run budget", output)

    def test_each_test_run_removes_the_containers_and_networks_the_tests_of_the_tree_left(
        self,
    ) -> None:
        tree = self.root.resolve() / ".mutants/tree/backend/crates/app-api"

        def container(identity: str, manifest: Path, *networks: str) -> dict:
            labels = {"dev.baukit.test": "true", "dev.baukit.test.manifest-dir": str(manifest)}
            return {"Id": identity, "Labels": labels, "Networks": list(networks)}

        self.docker(
            {
                "containers": [
                    container("killed-earlier", tree, "bridge"),
                    container("other-checkout", self.base / "other", "bridge"),
                ],
                "left_by_tests": [container("stopped-test", tree, "test-net", "dev-net")],
                "networks": [
                    {"Id": "test-net", "Name": "test-net", "Created": "2999-01-01T00:00:00.1Z"},
                    {"Id": "dev-net", "Name": "dev-net", "Created": "2020-01-01T00:00:00Z"},
                ],
            }
        )
        self.plan(planned("route", changed=True), cargo_tests=True)
        status, output = self.step()
        self.assertEqual(status, 0, output)
        changes = [
            line
            for line in self.docker_calls()
            if line.startswith(("cargo", "docker rm", "docker network rm"))
        ]
        self.assertEqual(
            changes,
            [
                "docker rm --force --volumes killed-earlier",
                "cargo nextest run",
                "docker rm --force --volumes stopped-test",
                "docker network rm test-net",
            ],
        )
        state = json.loads((self.base / "docker.json").read_text())
        self.assertEqual([c["Id"] for c in state["containers"]], ["other-checkout"])
        self.assertEqual([n["Id"] for n in state["networks"]], ["dev-net"])

    def test_the_fixtures_of_baukit_toml_are_shared_by_the_test_runs(self) -> None:
        (self.root / "fixture.sh").write_text(
            "trap 'echo fixture removed >> \"$FAKE_SERVER\"' EXIT\n"
            "trap 'exit 143' TERM\n"
            'echo fixture started >> "$FAKE_SERVER"\n'
            "echo FIXTURE_URL=http://fixture\n"
            "echo\n"
            "cat >/dev/null\n"
        )
        with (self.root / "baukit.toml").open("a") as settings:
            settings.write('[quality.mutants_fixtures]\nidentity = ["sh", "fixture.sh"]\n')
        self.plan(planned("route", changed=True), planned("fee", KERNEL))
        self.assertEqual(self.step()[0], 0)
        tests = [f"tests with {SERVER_URL}", "fixture at http://fixture"]
        self.assertEqual(
            self.server(),
            ["started", "fixture started", *tests, *tests, "fixture removed", "removed"],
        )

    def test_a_bad_budget_is_refused(self) -> None:
        self.budget(0, 1)
        self.plan(planned("a"))
        status, output = self.step()
        self.assertEqual(status, 1)
        self.assertIn("quality.mutants_budget_seconds.first_run must be a positive integer", output)

    def test_external_target_dir_reuses_warm_artifacts_and_treats_stamp_only_as_cold(self) -> None:
        external = self.base / "remote-caches/mutants-target"
        external.mkdir(parents=True)
        (external / ".stamp").write_text("stamp\n")
        self.environment["BAUKIT_MUTANTS_TARGET_DIR"] = str(external)
        self.budget(2, 1)
        self.plan(planned("a"), build_steps=15)
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("testing for up to 2 s", output)
        self.assertTrue((external / "steps").is_file())
        self.assertFalse((self.root / ".mutants/target").exists())
        shutil.rmtree(self.root / ".mutants/tree")
        status, output = self.step()
        self.assertEqual((status, self.mutated()), (0, ["a"]), output)
        self.assertFalse((self.root / ".mutants/target").exists())
        self.assertIn("testing for up to 1 s", self.step()[1])
        (external / "steps").unlink()
        self.assertIn("testing for up to 2 s", self.step()[1])

    def test_workspace_target_flag_reuses_backend_target_and_excludes_kani_proofs(self) -> None:
        self.environment["BAUKIT_MUTANTS_USE_WORKSPACE_TARGET"] = "1"
        self.plan(planned("a"))
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertTrue((self.root / "backend/target").is_dir())
        self.assertFalse((self.root / ".mutants/target").exists())
        recorded: list[list[str]] = []

        def fake_run(command: list[str], **_kwargs: object) -> subprocess.CompletedProcess[str]:
            recorded.append(command)
            return subprocess.CompletedProcess(command, 0, stdout="[]", stderr="")

        with unittest.mock.patch.object(mutants, "run_process", fake_run):
            mutants.listed_mutants()
        self.assertIn("--exclude-re", recorded[0])
        self.assertIn(r"\bproofs::", recorded[0])


if __name__ == "__main__":
    unittest.main()
