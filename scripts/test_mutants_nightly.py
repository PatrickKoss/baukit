"""The nightly Rust run rotates through its shards and tests code behind left-out features."""

from __future__ import annotations

import contextlib
import io
import json
import math
import os
import re
import shutil
import signal
import sys
import unittest
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from datetime import date, timedelta
from itertools import chain, product
from pathlib import Path
from threading import Event
from unittest import mock

import yaml
from test_mutants import mutants
from test_mutants_postgres import MutationRun, mutant

ANY_DAY = date(2026, 12, 12)
CYCLE = [ANY_DAY + timedelta(days=night) for night in range(mutants.NIGHTS)]
JOBS = range(1, mutants.NIGHT_JOBS + 1)
# Mutants that fail the run, by package, when the shards were sized.
# One shard of baukit-auth on a workstation: until its first mutant, and the caught mutants' tests
# without them.
MEASURED_START_SECONDS = 191
MEASURED_CHECK_SECONDS = 132
CRITICAL_MUTANTS = {
    "baukit-suite": 470,
    "baukit-auth": 405,
    "baukit-ratelimit": 135,
    "baukit-core": 118,
    "baukit-sync": 109,
    "baukit-erasure": 91,
    "baukit-push": 74,
    "baukit-egress": 67,
    "baukit-jobs": 31,
    "baukit-data-subject": 27,
    "baukit-integrations": 26,
}
SERVER_STOP_SECONDS = sys.modules["shared_postgres"].STOP_SECONDS
# From the start of a critical job on a hosted runner to its first mutation command.
SLOWEST_SETUP_SECONDS = 306
WORKFLOWS = Path(__file__).resolve().parents[1] / ".github/workflows"
RUST_MUTANTS = re.compile(r"--step mutants(-full)?$", re.MULTILINE)


def workflow_jobs(name: str) -> dict[str, dict]:
    return yaml.safe_load((WORKFLOWS / f"{name}.yml").read_text())["jobs"]


def installed_tools(steps: list[dict]) -> set[str]:
    return {tool for step in steps for tool in step.get("with", {}).get("install_args", "").split()}


def runs_rust_mutants(steps: list[dict]) -> bool:
    return any(RUST_MUTANTS.search(step.get("run", "")) for step in steps)


class RotationTest(unittest.TestCase):
    def test_a_day_gives_each_job_its_own_fixed_shard(self) -> None:
        self.assertEqual(mutants.night_shard(date(1, 1, 1), 1), mutants.NIGHT_JOBS + 1)
        self.assertEqual(mutants.night_shard(date(1, 1, 1), 2), mutants.NIGHT_JOBS + 2)
        for job in JOBS:
            self.assertEqual(
                mutants.night_shard(ANY_DAY, job),
                mutants.night_shard(CYCLE[-1] + timedelta(1), job),
            )

    def test_any_full_cycle_runs_every_shard_once(self) -> None:
        for offset in range(mutants.NIGHTS):
            days = [day + timedelta(days=offset) for day in CYCLE]
            shards = sorted(mutants.night_shard(day, job) for day, job in product(days, JOBS))
            self.assertEqual(shards, list(range(1, mutants.NIGHT_SHARDS + 1)))

    def test_critical_cycle_runs_every_critical_shard_once(self) -> None:
        critical_days = [
            ANY_DAY + timedelta(days=night) for night in range(mutants.CRITICAL_NIGHTS)
        ]
        critical_jobs = range(1, mutants.CRITICAL_NIGHT_JOBS + 1)
        shards = sorted(
            mutants.night_shard(day, job, mutants.CRITICAL_NIGHT_JOBS, mutants.CRITICAL_NIGHTS)
            for day, job in product(critical_days, critical_jobs)
        )
        self.assertEqual(shards, list(range(1, mutants.CRITICAL_NIGHT_SHARDS + 1)))


class WorkflowTest(unittest.TestCase):
    def test_every_job_with_rust_mutants_installs_what_the_cli_tests_call(self) -> None:
        jobs = {
            name: job.get("steps", [])
            for workflow in ("ci", "nightly")
            for name, job in workflow_jobs(workflow).items()
        }
        needed = installed_tools(jobs["cli"])
        self.assertTrue(needed)
        testing = {name: steps for name, steps in jobs.items() if runs_rust_mutants(steps)}
        self.assertGreaterEqual(set(testing), {"mutants", "mutants-critical", "mutants-full"})
        for name, steps in testing.items():
            with self.subTest(job=name):
                self.assertLessEqual(needed, installed_tools(steps))

    def test_each_critical_job_of_a_night_has_a_runner(self) -> None:
        jobs = workflow_jobs("nightly")
        for name, count in (
            ("mutants-critical", mutants.CRITICAL_NIGHT_JOBS),
            ("mutants-full", mutants.NIGHT_JOBS),
        ):
            with self.subTest(job=name):
                numbers = jobs[name]["strategy"]["matrix"]["job"]
                self.assertEqual(numbers, list(range(1, count + 1)))

    def test_waiting_critical_jobs_leave_runners_free_and_do_not_lengthen_the_night(self) -> None:
        jobs = workflow_jobs("nightly")
        critical = jobs["mutants-critical"]
        together = critical["strategy"]["max-parallel"]
        self.assertEqual(together, 6)
        rounds = math.ceil(mutants.CRITICAL_NIGHT_JOBS / together)
        self.assertLess(rounds * critical["timeout-minutes"], jobs["kani-full"]["timeout-minutes"])

    def test_a_critical_job_ends_before_its_runner_does(self) -> None:
        job = workflow_jobs("nightly")["mutants-critical"]
        seconds = (
            SLOWEST_SETUP_SECONDS
            + mutants.CRITICAL_NIGHT_LIMIT_SECONDS
            + mutants.UNMUTATED_GRACE_SECONDS
            + 2 * mutants.STOP_GRACE_SECONDS
            + SERVER_STOP_SECONDS
        )
        self.assertLess(seconds, 60 * job["timeout-minutes"])


class NightlyRunTest(MutationRun):
    def setUp(self) -> None:
        super().setUp()
        self.names = [mutant("store", line) for line in range(1, mutants.NIGHT_SHARDS + 24)]
        self.names += [mutant("api", line) for line in range(1, mutants.NIGHT_SHARDS + 2)]
        self.list_mutants(rust=self.names)

    def nightly(self, day: date = ANY_DAY, *arguments: str, job: int = 1) -> tuple[int, str]:
        return self.step("rust-full", "--nightly-job", str(job), "--date", str(day), *arguments)

    def cycle_of_job(self, job: int) -> list[tuple[int, str]]:
        return [self.nightly(day, job=job) for day in CYCLE]

    def names_tested(self) -> list[str]:
        return (self.state / "tested").read_text().splitlines()

    def build_directories(self) -> list[str]:
        return [path.name for path in (self.root / "rust/target/mutants").glob("*")]

    def test_a_full_run_deletes_its_builds_and_keeps_that_of_the_diff(self) -> None:
        self.step("rust-diff", "--base", "HEAD")
        self.step("rust-full")
        self.assertEqual(self.build_directories(), [])
        self.assertTrue((self.shared / "target/rust/debug").is_dir())
        self.assertTrue((self.root / ".ci-gate/mutants/full-rust-1/store/mutants.out").is_dir())

    def test_a_shard_deletes_the_build_of_a_workspace_before_it_tests_the_next(self) -> None:
        listed = {"rust": self.names, "cli": [{**mutant("store"), "name": "cli store"}]}
        (self.state / "mutants.json").write_text(json.dumps(listed))
        self.write("scripts/install-deploy-tools.sh", "")
        for in_the_target_of_the_checkout in ("0", "1"):
            self.environment[mutants.WORKSPACE_TARGET_VARIABLE] = in_the_target_of_the_checkout
            (self.state / "builds").unlink(missing_ok=True)
            with self.subTest(in_the_target_of_the_checkout=in_the_target_of_the_checkout):
                status, output = self.nightly()
                self.assertEqual(status, 0, output)
                builds = (self.state / "builds").read_text().splitlines()
                self.assertEqual(set(builds), {"rust", "cli"})

    def timing(self) -> dict:
        path = self.root / ".ci-gate/mutants/timing.json"
        return json.loads(path.read_text())["rust"] if path.exists() else {}

    def test_a_cycle_tests_every_mutant_exactly_once(self) -> None:
        runs = [self.copy(f"job-{job}") for job in JOBS]
        with ThreadPoolExecutor(len(runs)) as jobs:
            nights = list(jobs.map(NightlyRunTest.cycle_of_job, runs, JOBS))
        for status, output in chain.from_iterable(nights):
            self.assertEqual(status, 0, output)
        tested = chain.from_iterable(run.names_tested() for run in runs)
        self.assertEqual(Counter(tested), Counter(item["name"] for item in self.names))

    def test_a_run_without_a_shard_tests_every_mutant(self) -> None:
        status, output = self.step("rust-full")
        self.assertEqual(status, 0, output)
        self.assertEqual(Counter(self.names_tested()), Counter(item["name"] for item in self.names))

    def test_the_output_names_the_shard_and_the_length_of_a_cycle(self) -> None:
        number = mutants.night_shard(ANY_DAY, 2)
        _, output = self.nightly(job=2)
        self.assertIn(f"shard {number} of {mutants.NIGHT_SHARDS}", output)
        self.assertIn(f"A full cycle takes {mutants.NIGHTS} nights", output)
        self.assertIn(f"shard {number} of {mutants.NIGHT_SHARDS} is covered", output)

    def test_one_covered_shard_gives_each_package_its_own_estimate(self) -> None:
        self.nightly()
        self.assertEqual(self.timing()["packages"], {"api": 3, "store": 1})
        self.list_mutants(rust=[mutant("api", line) for line in range(1, 22)])
        self.assertIn("estimate 63 s for 21 mutants", self.step()[1])

    def test_a_shard_that_fails_in_one_package_is_not_covered(self) -> None:
        (self.state / "fails-api").touch()
        status, output = self.nightly()
        self.assertEqual((status, self.timing()), (1, {}))
        self.assertIn("failed and does not count as covered", output)

    def test_a_shard_cut_off_by_its_time_limit_is_not_covered(self) -> None:
        self.use_up_the_budget_in("store")
        status, output = self.nightly(ANY_DAY, "--time-limit", "3")
        self.assertEqual((status, self.timing(), self.servers()), (1, {}, []))
        self.assertIn("was cut off and does not count as covered", output)

    def test_an_interrupted_shard_is_not_covered(self) -> None:
        (self.state / "hangs").touch()
        command = ("rust-full", "--nightly-job", "1")
        with self.start(*command, start_new_session=True) as process:
            self.wait_for(self.runs)
            os.killpg(process.pid, signal.SIGINT)
            output, _ = process.communicate(timeout=60)
        self.assertEqual(self.build_directories(), [])
        self.assertNotEqual(process.returncode, 0)
        self.assertEqual((len(self.runs()), self.servers()), (1, []))
        self.assertIn("was cut off and does not count as covered", output)

    def test_a_stop_of_a_run_in_the_background_reaches_cargo(self) -> None:
        (self.state / "hangs").touch()
        (self.state / "clock-runs").touch()
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        with self.start("rust-full", "--nightly-job", "1") as process:
            self.wait_for(self.runs)
            process.terminate()
            output, _ = process.communicate(timeout=30)
        self.assertEqual((process.returncode, self.servers()), (mutants.INTERRUPTED_EXIT, []))
        self.assertIn("was cut off and does not count as covered", output)

    def test_blocking_only_selects_only_blocking_files_on_the_critical_cycle(self) -> None:
        kernel = {**mutant("store", 1), "file": KERNEL}
        non_blocking = {**mutant("api", 1), "file": "src/api.rs"}
        self.write(f"rust/{KERNEL}", "fn f() {}\n")
        self.write("rust/src/api.rs", "fn g() {}\n")
        self.list_mutants(rust=[kernel, non_blocking])
        status, output = self.nightly(ANY_DAY, "--blocking-only", job=1)
        self.assertEqual(status, 0, output)
        self.assertIn(f"of {mutants.CRITICAL_NIGHT_SHARDS}", output)
        self.assertIn(f"A full cycle takes {mutants.CRITICAL_NIGHTS} nights", output)
        self.assertEqual([run["package"] for run in self.runs()], ["store"])


class CriticalShardTest(MutationRun):
    def listed(self, counts: dict[str, int]) -> list[dict]:
        self.write(f"rust/{KERNEL}", "fn f() {}\n")
        return [
            {**mutant(package, line), "file": KERNEL}
            for package, count in counts.items()
            for line in range(1, count + 1)
        ]

    def shards(self, counts: dict[str, int], total: int) -> Counter[str]:
        with (
            mock.patch.object(mutants, "ROOT", self.root),
            mock.patch.object(mutants, "listed_mutants", return_value=self.listed(counts)),
        ):
            assigned = mutants.blocking_shard_assignments(["rust"], None, total)
        self.assertEqual(len(assigned), total)
        self.assertEqual({len(slot) for slot in assigned}, {1})
        shards: dict[str, list[str]] = {}
        for ((_, package, _, shard),) in assigned:
            shards.setdefault(package, []).append(shard.argument)
        for arguments in shards.values():
            self.assertEqual(arguments, [f"{n}/{len(arguments)}" for n in range(len(arguments))])
        return Counter({package: len(arguments) for package, arguments in shards.items()})

    def test_every_shard_has_a_mutant(self) -> None:
        for counts, total in (
            (CRITICAL_MUTANTS, mutants.CRITICAL_NIGHT_SHARDS),
            ({"store": 10, "api": 9}, 14),
        ):
            with self.subTest(total=total):
                for package, shards in self.shards(counts, total).items():
                    size = -(-counts[package] // shards)
                    self.assertEqual(shards, -(-counts[package] // size), package)

    def test_a_package_with_slow_tests_gets_smaller_shards(self) -> None:
        slow, fast = "baukit-auth", "baukit-core"
        shards = self.shards({slow: 60, fast: 60}, 12)
        self.assertGreater(shards[slow], 2 * shards[fast])

    def test_a_shard_of_every_package_fits_the_time_of_a_night(self) -> None:
        shards = self.shards(CRITICAL_MUTANTS, mutants.CRITICAL_NIGHT_SHARDS)
        for package, count in CRITICAL_MUTANTS.items():
            with self.subTest(package=package):
                largest = -(-count // shards[package])
                seconds = mutants.critical_seconds(package, largest)
                self.assertLess(seconds, 0.85 * mutants.CRITICAL_NIGHT_LIMIT_SECONDS)

    def test_the_estimate_of_a_shard_holds_the_run_without_the_mutants(self) -> None:
        start, each = mutants.CRITICAL_SECONDS["baukit-auth"]
        check = start * MEASURED_CHECK_SECONDS / MEASURED_START_SECONDS
        self.assertGreaterEqual(
            mutants.critical_seconds("baukit-auth", 7), int(start + 7 * each + check)
        )

    def test_a_night_warns_when_its_largest_shard_does_not_fit(self) -> None:
        counts = {"store": 30 * mutants.CRITICAL_NIGHT_SHARDS}
        self.list_mutants(rust=self.listed(counts))
        status, output = self.step(
            "rust-full", "--nightly-job", "1", "--date", str(ANY_DAY), "--blocking-only"
        )
        self.assertEqual(status, 0, output)
        self.assertIn("raise CRITICAL_NIGHT_SHARDS", output)


class StoppedShardTest(unittest.TestCase):
    def test_a_shard_stopped_before_its_next_package_is_not_covered(self) -> None:
        stopped = Event()
        stopped.set()
        tested = mutants.CargoRun("rust", "store", "shard-1", Path("store"), [])
        shard = mutants.ShardRun(mutants.Shard(1, mutants.NIGHT_SHARDS), [tested], statuses=[0])
        shard.test(mock.Mock(spec=mutants.SharedPostgres), None, stopped)
        with contextlib.redirect_stdout(io.StringIO()) as output:
            shard.report()
        self.assertIn("was cut off and does not count as covered", output.getvalue())

    def test_a_shard_stopped_in_its_last_run_or_in_the_retest_is_not_covered(self) -> None:
        for stopped_in in ("run_with_every_feature", "test_missed_against_workspace"):
            stopped = Event()

            def finish(name: str, stopped: Event = stopped, last: str = stopped_in) -> int:
                if name == last:
                    stopped.set()
                return 0

            tested = mutants.CargoRun("rust", "store", "shard-1", Path("absent/store"), [])
            shard = mutants.ShardRun(mutants.Shard(1, mutants.NIGHT_SHARDS), [tested])
            fakes = {
                name: lambda *_, name=name, finish=finish, **__: finish(name)
                for name in ("run_with_every_feature", "test_missed_against_workspace")
            }
            with self.subTest(stopped_in=stopped_in), mock.patch.multiple(mutants, **fakes):
                shard.test(mock.Mock(spec=mutants.SharedPostgres), None, stopped)
                self.assertFalse(shard.covered)


KERNEL = "src/kernels/store.rs"
COMMANDS = (("rust-diff", "--base", "HEAD"), ("rust-full", "--shard", "1"), ("rust-full",))


def kernel_mutant(line: int) -> dict:
    return {**mutant("store", line), "file": KERNEL}


class LeftOutFeatureTest(MutationRun):
    """`store` has a kernel file with code behind trace-validation."""

    def setUp(self) -> None:
        super().setUp()
        self.write(f"rust/{KERNEL}", '#[cfg(feature = "trace-validation")]\nfn f() {}\n')
        self.survivor = kernel_mutant(1)
        self.list_mutants(rust=[self.survivor, kernel_mutant(2), mutant("api")])

    def survivor_is(self, without_feature: str, with_feature: str) -> None:
        for name, summary in (("untraced", without_feature), ("traced", with_feature)):
            (self.state / f"{name}.json").write_text(json.dumps({self.survivor["name"]: summary}))

    def run_commands(self):
        for command in COMMANDS:
            with self.subTest(command=command):
                shutil.rmtree(self.root / ".ci-gate", ignore_errors=True)
                (self.state / "runs").unlink(missing_ok=True)
                yield self.step(*command)

    def runs_with_the_feature(self) -> list[dict]:
        return [run for run in self.runs() if "store/trace-validation" in run["features"]]

    def test_a_mutant_caught_or_not_compiled_with_the_feature_on_does_not_survive(self) -> None:
        for with_feature in ("CaughtMutant", "Unviable"):
            self.survivor_is("MissedMutant", with_feature)
            for status, output in self.run_commands():
                self.assertEqual(status, 0, output)
                self.assertIn("0 survived", output)
                self.assertEqual(len(self.runs_with_the_feature()), 1)

    def test_a_mutant_that_survives_both_runs_fails(self) -> None:
        self.survivor_is("MissedMutant", "MissedMutant")
        for status, output in self.run_commands():
            self.assertEqual(status, 1, output)
            self.assertIn(f"BLOCKS rust/{KERNEL}:1", output)

    def test_the_second_run_tests_only_the_survivor(self) -> None:
        self.survivor_is("MissedMutant", "CaughtMutant")
        self.step("rust-diff", "--base", "HEAD")
        tested = Counter((self.state / "tested").read_text().splitlines())
        self.assertEqual(tested.pop(self.survivor["name"]), 2)
        self.assertEqual(set(tested.values()), {1})

    def test_a_file_that_is_not_guarded_or_has_no_such_code_is_tested_once(self) -> None:
        self.survivor_is("MissedMutant", "CaughtMutant")
        self.write(f"rust/{KERNEL}", "fn f() {}\n")
        for status, _ in self.run_commands():
            self.assertEqual((status, self.runs_with_the_feature()), (1, []))
        self.write("rust/src/store.rs", '#[cfg(feature = "trace-validation")]\nfn f() {}\n')
        self.list_mutants(rust=[mutant("store")])
        for status, _ in self.run_commands():
            self.assertEqual((status, self.runs_with_the_feature()), (0, []))


class WorkspaceTestsTest(MutationRun):
    """A guarded mutant in `store` that the tests of `store` miss."""

    def setUp(self) -> None:
        super().setUp()
        self.write(f"rust/{KERNEL}", "fn f() {}\n")
        self.missed = kernel_mutant(1)
        self.list_mutants(rust=[self.missed, kernel_mutant(2), mutant("api")])
        self.summaries("untraced", "MissedMutant")

    def summaries(self, run: str, summary: str) -> None:
        (self.state / f"{run}.json").write_text(json.dumps({self.missed["name"]: summary}))

    def run_commands(self):
        for command in (*COMMANDS, ("rust-diff", "--base", "HEAD", "--no-budget")):
            with self.subTest(command=command):
                shutil.rmtree(self.root / ".ci-gate", ignore_errors=True)
                for name in ("runs", "tested"):
                    (self.state / name).unlink(missing_ok=True)
                yield self.step(*command)

    def test_the_tests_of_another_package_catch_it(self) -> None:
        self.summaries("workspace", "CaughtMutant")
        for status, output in self.run_commands():
            self.assertEqual(status, 0, output)
            self.assertIn("0 survived", output)
            tested = Counter((self.state / "tested").read_text().splitlines())
            self.assertEqual(tested.pop(self.missed["name"]), 2)
            self.assertEqual(set(tested.values()), {1})

    def test_one_run_tests_with_the_features_of_every_package(self) -> None:
        self.summaries("workspace", "CaughtMutant")
        for _ in self.run_commands():
            last = [run for run in self.runs() if run["package"] is None]
            features = ["api/default", "api/postgres", "store/default", "store/postgres"]
            self.assertEqual([sorted(run["features"]) for run in last], [features])

    def test_a_mutant_that_every_package_misses_fails(self) -> None:
        self.summaries("workspace", "MissedMutant")
        for status, output in self.run_commands():
            self.assertEqual(status, 1, output)
            self.assertIn(f"BLOCKS rust/{KERNEL}:1", output)

    def test_a_shard_cut_off_in_the_workspace_repeat_keeps_the_survivor_and_is_covered(
        self,
    ) -> None:
        self.use_up_the_budget_in("workspace")
        status, output = self.step("rust-full", "--shard", "1", "--time-limit", "5")
        self.assertEqual(status, 1, output)
        self.assertIn(f"BLOCKS rust/{KERNEL}:1", output)
        self.assertNotIn("missed by its own package", output)
        self.assertIn(f"shard 1 of {mutants.NIGHT_SHARDS} is covered", output)

    def test_a_shard_skips_the_workspace_repeat_when_less_time_is_left_than_the_unmutated_run(
        self,
    ) -> None:
        (self.state / "baseline-seconds").write_text("60")
        status, output = self.step("rust-full", "--shard", "1", "--time-limit", "30")
        self.assertEqual(status, 1, output)
        self.assertIn(f"BLOCKS rust/{KERNEL}:1", output)
        self.assertIn("skipping the workspace retest", output)
        self.assertIn(f"shard 1 of {mutants.NIGHT_SHARDS} is covered", output)
        self.assertEqual([run for run in self.runs() if run["package"] is None], [])


if __name__ == "__main__":
    unittest.main()
