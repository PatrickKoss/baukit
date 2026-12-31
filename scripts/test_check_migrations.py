"""The migrations step guards released files, and a stopped one removes its PostgreSQL container."""

import importlib.util
import os
import signal
import sys
import tempfile
import time
import unittest
from pathlib import Path
from typing import ClassVar

from process_runner import run_process, start_process

SCRIPT = Path(__file__).resolve().parent / "check-migrations.py"
WAIT_SECONDS = 20
DOCKER = """#!/bin/sh
echo "$*" >> "$DOCKER_STATE/calls"
case $1 in
  run) echo id; [ ! -f "$DOCKER_STATE/run-hangs" ] || sleep 60 ;;
  exec) sleep 60 ;;
  rm)
    [ ! -f "$DOCKER_STATE/second-stop" ] || kill -TERM 0
    echo "removed $4" >> "$DOCKER_STATE/calls" ;;
esac
"""
RELEASED = "rust/crates/baukit-jobs/migrations/0001_baukit_jobs.sql"
SPEC = importlib.util.spec_from_file_location("check_migrations", SCRIPT)
check_migrations = importlib.util.module_from_spec(SPEC)
sys.modules["check_migrations"] = check_migrations
SPEC.loader.exec_module(check_migrations)


class ReleasedFilesTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.released = self.root / RELEASED
        self.released.parent.mkdir(parents=True)
        self.released.write_text("CREATE TABLE jobs ();\n")
        self.git("init", "-q")
        self.commit()

    def git(self, *args: str) -> None:
        identity = ["-c", "user.name=test", "-c", "user.email=test@example.invalid"]
        run_process(["git", *identity, *args], cwd=self.root, check=True)

    def commit(self) -> None:
        self.git("add", "-A")
        self.git("commit", "-q", "--no-gpg-sign", "--allow-empty", "-m", "change")

    def release(self) -> None:
        self.git("tag", "v0.9.0")
        self.commit()
        self.git("tag", "v0.10.0")
        self.commit()

    def errors(self) -> list[str]:
        return check_migrations.released_file_errors(self.root)

    def test_a_new_file_passes(self) -> None:
        self.release()
        self.released.with_name("0002_new.sql").write_text("CREATE TABLE new ();\n")
        self.commit()
        self.assertEqual(self.errors(), [])

    def test_a_changed_file_fails(self) -> None:
        self.release()
        self.released.write_text("-- a new comment\nCREATE TABLE jobs ();\n")
        for _ in ("uncommitted", "committed"):
            [error] = self.errors()
            self.assertIn(RELEASED, error)
            self.assertIn("v0.10.0", error)
            self.commit()

    def test_a_renamed_or_deleted_file_fails(self) -> None:
        self.release()
        self.released.rename(self.released.with_name("0002_renamed.sql"))
        self.commit()
        [error] = self.errors()
        self.assertIn(RELEASED, error)

    def test_a_clone_without_release_tags_fails(self) -> None:
        [error] = self.errors()
        self.assertIn("fetch-depth: 0", error)

    def test_a_release_commit_is_compared_with_the_release_before_it(self) -> None:
        self.release()
        self.released.unlink()
        self.commit()
        self.git("tag", "v0.11.0")
        [error] = self.errors()
        self.assertIn("v0.10.0", error)


class AddNewTest(unittest.TestCase):
    PLAN = check_migrations.Plan([{"name": "jobs"}, {"name": "sync"}], frozenset(), "")

    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name, "head")
        self.release = Path(directory.name, "release")
        self.release_plan('[[crate]]\nname = "jobs"\n[[crate]]\nname = "sync"\n')

    def release_plan(self, crates: str) -> None:
        manifest = self.release / "rust" / "migrations.toml"
        manifest.parent.mkdir(parents=True, exist_ok=True)
        manifest.write_text(f'postgres_image = ""\n{crates}[shipped]\nfiles = []\n')

    def migration(self, root: Path, crate: str, name: str, sql: str) -> Path:
        path = root / "rust" / "crates" / crate / "migrations" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(sql)
        return path

    def in_both(self, crate: str, name: str, sql: str) -> Path:
        self.migration(self.root, crate, name, sql)
        return self.migration(self.release, crate, name, sql)

    def add_new(self) -> list[str]:
        return check_migrations.add_new(self.PLAN, self.release, self.root)

    def test_new_files_end_up_in_the_last_released_file(self) -> None:
        first = self.in_both("jobs", "0001_a.sql", "SELECT 1;\n")
        last = self.in_both("jobs", "0002_b.sql", "SELECT 2;\n")
        other = self.in_both("sync", "0001_a.sql", "SELECT 9;\n")
        self.migration(self.root, "jobs", "0004_d.sql", "SELECT 4;\n")
        self.migration(self.root, "jobs", "0003_c.sql", "SELECT 3;\n")
        self.assertEqual(
            self.add_new(),
            [
                "rust/crates/jobs/migrations/0003_c.sql",
                "rust/crates/jobs/migrations/0004_d.sql",
            ],
        )
        statements = [line for line in last.read_text().splitlines() if line.startswith("SELECT")]
        self.assertEqual(statements, ["SELECT 2;", "SELECT 3;", "SELECT 4;"])
        self.assertEqual(first.read_text(), "SELECT 1;\n")
        self.assertEqual(other.read_text(), "SELECT 9;\n")

    def test_new_files_do_not_end_up_in_a_file_that_a_product_applies_alone(self) -> None:
        base = self.in_both("jobs", "0001_a.sql", "SELECT 1;\n")
        separate = self.in_both("jobs", "0002_b.sql", "SELECT 2;\n")
        self.migration(self.root, "jobs", "0003_c.sql", "SELECT 3;\n")
        plan = check_migrations.Plan(
            [{"name": "jobs", "separate": ["0002_b.sql"]}], frozenset(), ""
        )
        check_migrations.add_new(plan, self.release, self.root)
        self.assertIn("SELECT 3;", base.read_text())
        self.assertEqual(separate.read_text(), "SELECT 2;\n")

    def add_to_sync_after_jobs(self) -> str:
        self.in_both("jobs", "0001_a.sql", "SELECT 1;\n")
        released = self.in_both("sync", "0001_a.sql", "SELECT 9;\n")
        self.migration(self.root, "sync", "0002_b.sql", "SELECT 10;\n")
        plan = check_migrations.Plan(
            [{"name": "jobs"}, {"name": "sync", "after": ["jobs"]}], frozenset(), ""
        )
        check_migrations.add_new(plan, self.release, self.root)
        return " ".join(
            line for line in released.read_text().splitlines() if line.startswith("SELECT")
        )

    def test_the_tables_of_a_crate_that_after_names_since_the_release_come_first(self) -> None:
        self.assertEqual(self.add_to_sync_after_jobs(), "SELECT 9; SELECT 1; SELECT 10;")

    def test_a_crate_that_after_named_in_the_release_is_not_added_again(self) -> None:
        self.release_plan('[[crate]]\nname = "jobs"\n[[crate]]\nname = "sync"\nafter = ["jobs"]\n')
        self.assertEqual(self.add_to_sync_after_jobs(), "SELECT 9; SELECT 10;")

    def test_the_joined_file_runs_in_one_transaction(self) -> None:
        last = self.in_both(
            "jobs", "0001_a.sql", "-- no-transaction\nCREATE INDEX CONCURRENTLY a ON t (a);\n"
        )
        self.migration(self.root, "jobs", "0002_b.sql", "drop index concurrently a;\n")
        self.add_new()
        self.assertIn("CREATE INDEX a ON t (a);", last.read_text())
        self.assertIn("drop index a;", last.read_text())

    def test_a_release_without_the_crate_or_without_new_files_stays_as_it_is(self) -> None:
        released = self.in_both("jobs", "0001_a.sql", "CREATE INDEX CONCURRENTLY a ON t (a);\n")
        self.migration(self.root, "sync", "0001_a.sql", "SELECT 1;\n")
        self.assertEqual(self.add_new(), [])
        self.assertEqual(released.read_text(), "CREATE INDEX CONCURRENTLY a ON t (a);\n")


class AdaptTestsTest(unittest.TestCase):
    SETUP: ClassVar = {"release": "v1.0.0", "file": "tests/a.rs", "old": "TRUNCATE a", "new": "x"}

    def adapted(self, source: str, tag: str) -> str:
        with tempfile.TemporaryDirectory() as directory:
            test = Path(directory, "tests", "a.rs")
            test.parent.mkdir()
            test.write_text(source)
            check_migrations.adapt_tests([self.SETUP], Path(directory), tag)
            return test.read_text()

    def test_only_the_named_release_is_changed(self) -> None:
        self.assertEqual(self.adapted("run(TRUNCATE a)", "v1.0.0"), "run(x)")
        self.assertEqual(self.adapted("run(TRUNCATE a)", "v1.1.0"), "run(TRUNCATE a)")

    def test_a_setup_that_changes_nothing_fails(self) -> None:
        with self.assertRaises(SystemExit):
            self.adapted("run()", "v1.0.0")


class StoppedStepTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.state = Path(directory.name)
        docker = self.state / "docker"
        docker.write_text(DOCKER)
        docker.chmod(0o755)

    def calls(self) -> list[str]:
        path = self.state / "calls"
        return path.read_text().splitlines() if path.exists() else []

    def stop_during(self, call: str, stop: int = signal.SIGTERM) -> None:
        environment = {
            **os.environ,
            "PATH": f"{self.state}{os.pathsep}{os.environ['PATH']}",
            "DOCKER_STATE": str(self.state),
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        command = [sys.executable, str(SCRIPT), "double-apply"]
        with start_process(command, env=environment, start_new_session=True) as process:
            gives_up = time.monotonic() + WAIT_SECONDS
            while not any(line.startswith(call) for line in self.calls()):
                self.assertLess(time.monotonic(), gives_up, f"docker {call} was not called")
                time.sleep(0.05)
            process.send_signal(stop)
            self.assertEqual(process.wait(WAIT_SECONDS), 128 + stop)
        started = self.calls()[0].split()
        name = started[started.index("--name") + 1]
        self.assertEqual(self.calls()[-1], f"removed {name}")

    def test_a_stop_while_the_server_runs_removes_it(self) -> None:
        self.stop_during("exec")

    def test_a_hangup_or_interrupt_removes_the_server(self) -> None:
        for stop in (signal.SIGHUP, signal.SIGINT):
            with self.subTest(stop):
                (self.state / "calls").unlink(missing_ok=True)
                self.stop_during("exec", stop)

    def test_a_second_stop_does_not_cut_off_the_removal(self) -> None:
        (self.state / "second-stop").touch()
        self.stop_during("exec")

    def test_a_stop_while_the_server_starts_removes_it(self) -> None:
        (self.state / "run-hangs").touch()
        self.stop_during("run")


if __name__ == "__main__":
    unittest.main()
