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


FAKE_CARGO = """#!INTERPRETER
import json, os, re, signal, sys, time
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


if "--list" in arguments:
    chosen = [e for e in plan["mutants"] if "--in-diff" not in arguments or e["changed"]]
    print(json.dumps([mutant(entry) for entry in chosen]))
    sys.exit(0)

signal.signal(signal.SIGINT, lambda *_: sys.exit(70))
with open(os.environ["FAKE_CALLS"], "a") as calls:
    calls.write("start\\n")
built = Path(os.environ["CARGO_TARGET_DIR"], "steps")
built.parent.mkdir(parents=True, exist_ok=True)
done = int(built.read_text()) if built.exists() else 0
while done < plan["build_steps"]:
    time.sleep(0.2)
    done += 1
    built.write_text(str(done))
output = Path(arguments[arguments.index("--output") + 1], "mutants.out")
output.mkdir(parents=True)
outcomes = [{"scenario": "Baseline", "summary": "Success", "phase_results": [{"duration": 1}]}]
patterns = [arguments[i + 1] for i, part in enumerate(arguments) if part == "--re"]
for entry in plan["mutants"]:
    if patterns and not any(re.search(pattern, entry["name"]) for pattern in patterns):
        continue
    if "--in-diff" in arguments and not entry["changed"]:
        continue
    time.sleep(entry.get("seconds", 0))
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
        shutil.copy(sys.modules["process_runner"].__file__, scripts)
        for name in (KERNEL, ROUTES):
            source = self.root / "backend" / name
            source.parent.mkdir(parents=True)
            source.write_text("pub fn f() {}\n")
        (self.root / ".gitignore").write_text(".mutants/\n__pycache__/\n")
        self.budget(30, 30)
        cargo = self.base / "bin/cargo"
        cargo.parent.mkdir()
        cargo.write_text(FAKE_CARGO.replace("INTERPRETER", sys.executable))
        cargo.chmod(0o755)
        self.environment = {
            "PATH": f"{cargo.parent}:{os.environ['PATH']}",
            "HOME": str(self.base),
            "FAKE_PLAN": str(self.base / "plan.json"),
            "FAKE_CALLS": str(self.base / "calls"),
            "PYTHONDONTWRITEBYTECODE": "1",
            "BAUKIT_GATE_LOG_DIR": str(self.logs),
        }
        self.git("init", "-q")
        self.git("add", "-A")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "a")

    def git(self, *arguments: str) -> None:
        subprocess.run(["git", *arguments], cwd=self.root, check=True, env=self.environment)

    def budget(self, first_run: int, later: int) -> None:
        (self.root / "baukit.toml").write_text(
            f"[quality.mutants_budget_seconds]\nfirst_run = {first_run}\nlater = {later}\n"
        )

    def plan(self, *entries: dict, build_steps: int = 0) -> None:
        plan = {"mutants": entries, "build_steps": build_steps}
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

    def mutated(self) -> list[str]:
        calls = (self.base / "calls").read_text().splitlines()
        return [line.split()[2] for line in calls if line != "start"]

    def timing(self) -> dict:
        return json.loads((self.root / ".mutants/timing.json").read_text())

    def not_stored(self) -> bool:
        return (self.logs / "mutants.no-store").exists()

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
        (self.root / "backend" / KERNEL).write_text("pub fn f() { g() }\n")
        self.step()
        self.assertEqual(self.mutated(), ["fee"])

    def test_the_first_run_budget_lasts_until_a_mutant_was_tested(self) -> None:
        self.budget(2, 1)
        self.plan(planned("a"), build_steps=15)
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("testing for up to 2 s", output)
        last = output.splitlines()[-1]
        self.assertRegex(last, r"0 mutants tested, build not finished after \d+ s$")
        self.assertTrue(self.not_stored())
        self.assertFalse((self.root / ".mutants/timing.json").exists())
        status, output = self.step()
        self.assertIn("testing for up to 2 s", output)
        self.assertEqual((status, self.mutated()), (0, ["a"]), output)
        self.assertIn("testing for up to 1 s", self.step()[1])

    def test_the_second_run_in_a_row_without_a_mutant_fails(self) -> None:
        self.budget(1, 1)
        self.plan(planned("a"), build_steps=1000)
        self.assertEqual(self.step()[0], 0)
        status, output = self.step()
        self.assertEqual(status, 1, output)
        self.assertIn("Raise first_run in [quality.mutants_budget_seconds]", output)
        self.assertIn("0 mutants tested", output.splitlines()[-1])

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

    def test_a_bad_budget_is_refused(self) -> None:
        self.budget(0, 1)
        self.plan(planned("a"))
        status, output = self.step()
        self.assertEqual(status, 1)
        self.assertIn("quality.mutants_budget_seconds.first_run must be a positive integer", output)


if __name__ == "__main__":
    unittest.main()
