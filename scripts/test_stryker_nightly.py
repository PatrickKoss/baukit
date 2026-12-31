"""A nightly Stryker shard starts from saved results, stops in time and says what it left out."""

from __future__ import annotations

import contextlib
import io
import json
import os
import tempfile
import time
import unittest
import zipfile
from pathlib import Path
from unittest import mock

import stryker_results
from test_mutants import mutants
from test_mutants_nightly import workflow_jobs

SUMMARY_LIMIT_BYTES = 1024 * 1024
SLOWEST_SETUP_SECONDS = 300
REPOSITORY = "owner/demo"


def results(*statuses: str, replacement: str = "false") -> dict:
    listed = [
        {
            "status": status,
            "mutatorName": "BooleanLiteral",
            "replacement": replacement,
            "location": {"start": {"line": line}},
        }
        for line, status in enumerate(statuses, start=1)
    ]
    return {"files": {"src/index.ts": {"mutants": listed}}}


class Checkout(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.summary = self.root / "summary.md"
        for package in ("done", "slow"):
            source = self.root / mutants.PACKAGES / package / "src/index.ts"
            source.parent.mkdir(parents=True)
            source.write_text("export const x = 1;\n")
            manifest = source.parents[1] / "package.json"
            manifest.write_text(json.dumps({"scripts": {"mutate": "stryker run"}}))
        for patch in (
            mock.patch.object(mutants, "ROOT", self.root),
            mock.patch.dict(os.environ, GITHUB_STEP_SUMMARY=str(self.summary)),
        ):
            patch.start()
            self.addCleanup(patch.stop)

    def saved(self, package: str) -> Path:
        return self.root / stryker_results.incremental_file(package)

    def write(self, path: Path, report: dict) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(report))


class ShardTest(Checkout):
    def run_shard(self, status: int | None, finished: dict[str, dict]) -> tuple[int, str]:
        def turbo(_packages: list[str], _arguments: list[str], deadline: float = 0) -> int | None:
            self.deadline = deadline
            for package, report in finished.items():
                self.write(mutants.stryker_report(package), report)
                self.write(self.saved(package), report)
            return status

        output = io.StringIO()
        with (
            mock.patch.object(mutants, "run_turbo_mutate", turbo),
            mock.patch.object(mutants, "survivors", return_value=0),
            contextlib.redirect_stdout(output),
        ):
            code = mutants.main(["ts-full", "--shard", "1/1"])
        return code, output.getvalue()

    def test_a_shard_that_runs_out_of_time_with_progress_warns_and_names_what_is_left(self) -> None:
        self.write(self.saved("slow"), results("Killed", "Killed"))
        self.write(mutants.stryker_report("slow"), results("Killed"))
        code, output = self.run_shard(None, {"done": results("Killed", "Survived")})
        self.assertEqual(code, 0)
        self.assertLessEqual(self.deadline - time.monotonic(), mutants.STRYKER_SHARD_LIMIT_SECONDS)
        self.assertIn("::warning::", output)
        self.assertIn("1 of 2 packages are finished", output)
        self.assertIn("NOT FINISHED slow: 0 mutants tested, 2 results saved", output)
        self.assertNotIn("NOT FINISHED done", output)
        summary = self.summary.read_text()
        self.assertIn("Not every mutant was tested", summary)
        self.assertIn("| slow | not finished, 2 results saved |", summary)
        self.assertIn("| done | 2 | 1 | 0 | 1 | 0 |", summary)

    def test_a_cut_off_shard_with_no_progress_fails(self) -> None:
        self.write(self.saved("slow"), results("Killed"))
        code, _output = self.run_shard(None, {})
        self.assertEqual(code, 1)

    def test_a_package_unfinished_past_the_run_limit_fails_the_shard(self) -> None:
        self.write(self.saved("slow"), results("Killed"))
        for _ in range(mutants.MAX_UNFINISHED_STRYKER_RUNS):
            code, _output = self.run_shard(None, {"done": results("Killed")})
            self.assertEqual(code, 0)
        code, output = self.run_shard(None, {"done": results("Killed")})
        self.assertEqual(code, 1)
        self.assertIn("unfinished for more than", output)
        self.assertIn("slow", output)

    def test_a_failed_shard_still_fails(self) -> None:
        code, _output = self.run_shard(1, {"done": results("Killed")})
        self.assertEqual(code, 1)

    def test_a_complete_shard_passes_and_claims_nothing_is_left(self) -> None:
        code, output = self.run_shard(0, {"done": results("Killed"), "slow": results("Killed")})
        self.assertEqual(code, 0)
        self.assertNotIn("NOT FINISHED", output)
        self.assertNotIn("Not every mutant", self.summary.read_text())

    def test_the_summary_stays_small_and_counts_the_survivors_it_leaves_out(self) -> None:
        many = results(*["Survived"] * 5000, replacement="a very\nlong replacement " * 100)
        self.run_shard(0, {"done": many, "slow": results("Killed")})
        summary = self.summary.read_text()
        self.assertLess(len(summary.encode()), SUMMARY_LIMIT_BYTES / 10)
        shown = stryker_results.SUMMARY_SURVIVORS
        self.assertIn(f"{5000 - shown} more survivors are in the job log", summary)
        self.assertEqual(summary.count("packages/done/src/index.ts:"), shown)

    def test_the_test_runs_of_single_mutants_cannot_write_to_the_job_summary(self) -> None:
        program = self.root / "bin/corepack"
        program.parent.mkdir()
        program.write_text('#!/bin/sh\necho noise >> "${GITHUB_STEP_SUMMARY:-/dev/null}"\n')
        program.chmod(0o755)
        path = f"{program.parent}:{os.environ['PATH']}"
        with (
            mock.patch.object(mutants, "install_stryker"),
            mock.patch.dict(os.environ, PATH=path),
        ):
            self.assertEqual(mutants.run_turbo_mutate(["done"], []), 0)
        self.assertFalse(self.summary.exists())

    def test_turbo_continues_remaining_packages_when_one_package_fails(self) -> None:
        recorded: list[list[str]] = []

        @contextlib.contextmanager
        def capture(command: list[str], *_: object, **__: object):
            recorded.append(command)
            yield object()

        with (
            mock.patch.object(mutants, "install_stryker"),
            mock.patch.object(mutants, "running_process", capture),
            mock.patch.object(mutants, "wait_until", return_value=1),
        ):
            self.assertEqual(mutants.run_turbo_mutate(["done", "slow"], []), 1)
        self.assertEqual(len(recorded), 1)
        self.assertIn("--continue", recorded[0])


class SavedResultsTest(Checkout):
    """A fake Stryker keeps the results it finds and is cut off after one mutant of its own."""

    def setUp(self) -> None:
        super().setUp()
        self.test = self.saved("slow").parents[1] / "src/index.test.ts"
        self.test.write_text("old test")
        report = results("Survived", "Survived", "Killed")
        static, covered, killed = report["files"]["src/index.ts"]["mutants"]
        static |= {"static": True, "duration": 7}
        covered["duration"] = 7
        killed |= {"static": True, "duration": 7}
        report["testFiles"] = {"src/index.test.ts": {"source": "old test", "tests": []}}
        self.write(self.saved("slow"), report)

    def run_stryker(self) -> list[int]:
        with (
            mock.patch.object(mutants, "install_stryker"),
            mock.patch.object(mutants, "running_process"),
            mock.patch.object(mutants, "wait_until", self.cut_off),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            mutants.run_turbo_mutate(["slow"], [])
        return self.kept

    def cut_off(self, *_: object) -> None:
        report = json.loads(self.saved("slow").read_text())
        listed = report["files"]["src/index.ts"]["mutants"]
        self.kept = [mutant["location"]["start"]["line"] for mutant in listed]
        listed.append({"status": "Killed", "duration": 3})
        self.write(self.saved("slow"), report)

    def test_a_new_test_file_makes_static_survivors_run_again(self) -> None:
        self.test.with_name("new.test.ts").write_text("new test")
        self.assertEqual(self.run_stryker(), [2, 3])

    def test_a_changed_test_makes_static_survivors_run_again(self) -> None:
        self.test.write_text("new test")
        self.assertEqual(self.run_stryker(), [2, 3])

    def test_static_survivors_keep_their_result_while_the_tests_are_the_same(self) -> None:
        self.test.with_name("page.browser.test.ts").write_text("not a unit test")
        self.assertEqual(self.run_stryker(), [1, 2, 3])

    def test_a_run_that_was_cut_off_counts_only_the_mutants_it_tested(self) -> None:
        self.run_stryker()
        self.assertEqual(stryker_results.tested_mutants(self.root, "slow"), 1)
        self.assertEqual(stryker_results.saved_results(self.root, "slow"), 4)


class SplitTest(unittest.TestCase):
    def test_every_package_is_in_one_shard_and_the_longest_ones_are_apart(self) -> None:
        packages = mutants.mutated_packages()
        shards = [mutants.shard_ts_packages(packages, index, 4) for index in range(1, 5)]
        self.assertEqual(sorted(name for shard in shards for name in shard), packages)
        longest = sorted(packages, key=mutants.stryker_seconds)[-4:]
        self.assertEqual([len(set(longest) & set(shard)) for shard in shards], [1] * 4)

    def test_the_run_stops_before_the_job_does(self) -> None:
        job = workflow_jobs("nightly")["ts-mutants-full"]
        seconds = (
            SLOWEST_SETUP_SECONDS + mutants.STRYKER_SHARD_LIMIT_SECONDS + mutants.STOP_GRACE_SECONDS
        )
        self.assertLess(seconds, job["timeout-minutes"] * 60)


class RestoreTest(Checkout):
    def setUp(self) -> None:
        super().setUp()
        self.artifacts: list[dict] = []
        self.archives: dict[str, bytes] = {}
        patch = mock.patch.object(stryker_results, "gh_api", self.gh_api)
        patch.start()
        self.addCleanup(patch.stop)

    def gh_api(self, path: str) -> bytes:
        if path in self.archives:
            return self.archives[path]
        name = path.partition("name=")[2].partition("&")[0]
        found = [artifact for artifact in self.artifacts if artifact["name"] == name]
        return json.dumps({"artifacts": found}).encode()

    def upload(self, shard: int, day: int, files: dict[str, str], **run: object) -> None:
        number = len(self.artifacts) + 1
        content = io.BytesIO()
        with zipfile.ZipFile(content, "w") as archive:
            for name, text in files.items():
                archive.writestr(name, text)
        self.archives[f"repos/{REPOSITORY}/actions/artifacts/{number}/zip"] = content.getvalue()
        origin = {"head_branch": "main", "head_repository_id": 1, "repository_id": 1}
        self.artifacts.append(
            {
                "id": number,
                "name": f"stryker-incremental-{shard}",
                "expired": False,
                "created_at": f"2026-01-{day:02}T00:00:00Z",
                "workflow_run": origin | run,
            }
        )

    def restore(self, shard: str) -> str:
        output = io.StringIO()
        with (
            mock.patch.dict(os.environ, GH_REPO=REPOSITORY),
            contextlib.redirect_stdout(output),
        ):
            self.assertEqual(mutants.main(["ts-restore", "--shard", shard]), 0)
        return output.getvalue()

    def test_a_package_that_moved_to_another_shard_keeps_its_newest_results(self) -> None:
        done, slow = (str(stryker_results.incremental_file(name)) for name in ("done", "slow"))
        timing = str(stryker_results.TIMING)
        self.upload(2, 3, {done: "newest", timing: "of shard 2"})
        self.upload(1, 1, {done: "outdated", slow: "outdated"})
        self.upload(1, 2, {done: "older", slow: "older", timing: "of shard 1"})
        with mock.patch.object(mutants, "shard_ts_packages", return_value=["done", "slow"]):
            output = self.restore("1/2")
        self.assertEqual(self.saved("done").read_text(), "newest")
        self.assertEqual(self.saved("slow").read_text(), "older")
        self.assertEqual((self.root / timing).read_text(), "of shard 1")
        self.assertIn("restored 2 of 2 packages", output)

    def test_results_of_a_fork_are_not_used_and_a_cold_start_is_named(self) -> None:
        done = str(stryker_results.incremental_file("done"))
        self.upload(1, 1, {done: "foreign"}, head_repository_id=2)
        self.upload(1, 2, {done: "branch"}, head_branch="feature")
        output = self.restore("1/1")
        self.assertFalse(self.saved("done").exists())
        self.assertIn("these start from nothing: done, slow", output)

    def test_an_artifact_with_another_layout_fails_instead_of_starting_cold(self) -> None:
        self.upload(1, 1, {"done/reports/stryker-incremental.json": "{}"})
        with self.assertRaisesRegex(SystemExit, "holds no results"):
            self.restore("1/1")


if __name__ == "__main__":
    unittest.main()
