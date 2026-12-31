#!/usr/bin/env python3

import contextlib
import hashlib
import importlib.util
import io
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
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import BinaryIO

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))
SPEC = importlib.util.spec_from_file_location("mutants", Path(__file__).with_name("mutants.py"))
mutants = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = mutants
SPEC.loader.exec_module(mutants)
mutants_build = sys.modules["mutants_build"]
MEGABYTE = 1024**2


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


WAIT_SECONDS = 20
CHILD = """
import signal, time
signal.signal(signal.SIGINT, signal.SIG_DFL)
print("ready", flush=True)
time.sleep(60)
"""


class ClosesSlowly:
    """The stdin of a holder. After it closes, nothing happens until the holder removes its server."""

    def __init__(self, stdin: BinaryIO, removing: Path) -> None:
        self.stdin = stdin
        self.removing = removing

    def close(self) -> None:
        self.stdin.close()
        gives_up = time.monotonic() + WAIT_SECONDS
        while not self.removing.exists() and time.monotonic() < gives_up:
            time.sleep(0.01)


class StopsWhenLocked:
    """The lock of a process. A stop signal arrives right after it is taken for the first time."""

    def __init__(self, lock: contextlib.AbstractContextManager) -> None:
        self.lock = lock
        self.arrived = False

    def acquire(self, *arguments: object) -> bool:
        taken = self.lock.acquire(*arguments)
        if taken and not self.arrived:
            self.arrived = True
            os.kill(os.getpid(), signal.SIGTERM)
        return taken

    def release(self) -> None:
        self.lock.release()

    def __enter__(self) -> bool:
        return self.acquire()

    def __exit__(self, *_: object) -> None:
        self.release()


def kill(pid: int) -> None:
    with contextlib.suppress(ProcessLookupError):
        os.kill(pid, signal.SIGKILL)


class WaitTest(unittest.TestCase):
    def test_a_stop_while_the_process_is_locked_ends_it_without_the_grace_time(self) -> None:
        self.addCleanup(signal.signal, signal.SIGTERM, signal.getsignal(signal.SIGTERM))
        signal.signal(signal.SIGTERM, mutants.raise_interrupt)
        for stop, sent in (
            (mutants.interrupt, signal.SIGINT),
            (mutants.terminate_group, signal.SIGTERM),
        ):
            with self.subTest(stop=stop.__name__):
                command = [sys.executable, "-c", CHILD]
                options = {"stdout": subprocess.PIPE, "start_new_session": True}
                with (
                    self.assertRaises(KeyboardInterrupt),
                    mutants.running_process(command, stop, **options) as process,
                ):
                    process.stdout.readline()
                    process._waitpid_lock = StopsWhenLocked(process._waitpid_lock)
                    mutants.wait_until(process, time.monotonic() + WAIT_SECONDS, stop)
                self.assertEqual(process.returncode, -sent)

    def test_a_stop_while_a_program_starts_ends_it(self) -> None:
        self.addCleanup(signal.signal, signal.SIGTERM, signal.getsignal(signal.SIGTERM))
        signal.signal(signal.SIGTERM, mutants.raise_interrupt)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "tree" / mutants.WORKSPACE).mkdir(parents=True)
            build = mutants.Build(root, root / "target")
            for name in ("cargo", "cargo-mutants"):
                (root / name).write_text("#!/bin/sh\nexec sleep 60\n")
                (root / name).chmod(0o755)

            def run_mutants() -> None:
                servers = mutants.SharedServers(None, [])
                mutants.cargo_mutants(servers, build, root / "output", [])

            def run_unmutated() -> None:
                command = ["cargo-mutants"]
                mutants.RunsWithoutMutant(build, {}, root / "log", None).run(command)

            with (
                unittest.mock.patch.object(mutants, "copy_repository"),
                unittest.mock.patch.object(mutants, "cargo_wrapper"),
                unittest.mock.patch.object(mutants, "remove_leftover_containers"),
                unittest.mock.patch.dict(os.environ, PATH=f"{root}:/usr/bin:/bin"),
            ):
                for run in (run_mutants, run_unmutated):
                    with self.subTest(run.__name__):
                        self.assert_a_stop_at_the_start_ends_the_child(run)

    def assert_a_stop_at_the_start_ends_the_child(self, run: Callable[[], None]) -> None:
        pids = []

        class StoppedAtTheStart(subprocess.Popen):
            def _execute_child(self, *arguments: object) -> None:
                super()._execute_child(*arguments)
                pids.append(self.pid)
                os.kill(os.getpid(), signal.SIGTERM)

        with (
            unittest.mock.patch.object(subprocess, "Popen", StoppedAtTheStart),
            self.assertRaises(KeyboardInterrupt),
        ):
            run()
        (pid,) = pids
        self.addCleanup(kill, pid)
        with self.assertRaises(ProcessLookupError, msg="the program runs on"):
            os.kill(pid, 0)


class SharedServerTest(unittest.TestCase):
    def test_a_holder_that_removes_its_server_is_not_stopped_again(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "holder.sh").write_text(
                "trap 'touch removing; sleep 1; touch removed' EXIT\n"
                "trap 'exit 143' TERM\n"
                "echo url\n"
                "cat >/dev/null\n"
            )
            with mutants.SharedPostgres(["sh", "holder.sh"], root) as server:
                self.assertEqual(server.url(None), "url")
                server.holder.stdin = ClosesSlowly(server.holder.stdin, root / "removing")
            self.assertTrue((root / "removed").exists())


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


class CopyTest(unittest.TestCase):
    def test_the_copy_of_another_checkout_drops_its_crates_and_links(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory, "tree")
            for name in ("first", "second"):
                root = Path(directory, name)
                (root / "crates" / name / "src").mkdir(parents=True)
                (root / "crates" / name / "src/lib.rs").write_text("")
                for package in ("web", name):
                    (root / package / "node_modules").mkdir(parents=True)
                    (root / package / "package.json").write_text("{}")
                (root / ".gitignore").write_text("node_modules/\n")
                subprocess.run(["git", "init", "-q"], cwd=root, check=True)
                with unittest.mock.patch.object(mutants, "ROOT", root):
                    mutants.copy_repository(tree)
            self.assertEqual(os.listdir(tree / "crates"), ["second"])
            self.assertEqual((tree / "web/node_modules").readlink(), root / "web/node_modules")
            self.assertFalse((tree / "first").exists())
            self.assertTrue(Path(directory, "first/web/node_modules").is_dir())

    def test_a_listed_file_that_another_step_removes_is_left_out(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root, tree = Path(directory, "repo"), Path(directory, "tree")
            root.mkdir()
            (root / "kept.rs").write_text("")
            (root / "temporary.ts").write_text("")
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            with unittest.mock.patch.object(mutants, "ROOT", root):
                mutants.copy_repository(tree)
                listed = mutants.repository_files()
                (root / "temporary.ts").unlink()
                with unittest.mock.patch.object(mutants, "repository_files", return_value=listed):
                    mutants.copy_repository(tree)
                    files = mutants.Inputs.read("tools").files
            self.assertEqual([path.name for path in tree.iterdir()], ["kept.rs"])
            self.assertEqual(list(files), ["kept.rs"])


class RoomTest(unittest.TestCase):
    """The folders of the products `new`, `middle` and `old`, which last ran in that order."""

    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.base = Path(directory.name)
        self.folders = self.base / "baukit/mutants"
        self.outside = self.base / "outside"
        self.outside.mkdir()
        (self.outside / "kept").touch()
        for age, name in enumerate(("own", "new", "middle", "old")):
            folder = self.folders / name
            (folder / "target").mkdir(parents=True)
            (folder / "target/built").write_bytes(b"x" * MEGABYTE)
            (folder / "modules").symlink_to(self.outside)
            (folder / "run.lock").touch()
            os.utime(folder / "run.lock", (1000 - age, 1000 - age))
        for name, value in (
            ("COLD_BUILD_BYTES", 2 * MEGABYTE),
            ("LATER_BUILD_BYTES", MEGABYTE),
            ("BYTES_PER_GB", MEGABYTE),
        ):
            patch = unittest.mock.patch.object(mutants_build, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    def shared(self, limit: int, product: object = "own", free: int = 100) -> None:
        environment = {"XDG_CACHE_HOME": str(self.base), "BAUKIT_MUTANTS_CACHE_GB": str(limit)}
        compiler = self.folders / "own/rustc.txt"
        compiler.write_text("rustc 1")
        with (
            unittest.mock.patch.dict(os.environ, environment),
            unittest.mock.patch.object(mutants_build, "free_bytes", lambda _: free * MEGABYTE),
            contextlib.redirect_stdout(io.StringIO()),
            mutants_build.shared_build(product, "rustc 1"),
        ):
            pass

    def built(self) -> list[str]:
        return sorted(path.parts[-3] for path in self.folders.glob("*/target/built"))

    def test_the_products_that_ran_longest_ago_go_until_the_limit_fits(self) -> None:
        self.shared(6)
        self.assertEqual(self.built(), ["middle", "new", "old", "own"])
        self.shared(4)
        self.assertEqual(self.built(), ["new", "own"])
        self.assertEqual(os.listdir(self.folders / "old"), ["run.lock"])
        self.assertTrue((self.outside / "kept").exists())

    def test_a_build_with_a_compiler_cache_needs_less_room(self) -> None:
        with unittest.mock.patch.object(mutants_build, "COLD_CACHED_BUILD_BYTES", MEGABYTE):
            for wrapper, whole in (("none", 2), ("sccache", 1), ("kache", 1), ("other", 2)):
                identity = mutants_build.compiler_identity("rustc 1", {"RUSTC_WRAPPER": wrapper})
                self.assertEqual(mutants_build.cold_build_bytes(identity), whole * MEGABYTE)

    def test_a_folder_that_a_run_uses_stays(self) -> None:
        with mutants_build.only_run(self.folders / "old"):
            os.utime(self.folders / "old/run.lock", (1, 1))
            self.shared(5)
        self.assertEqual(self.built(), ["new", "old", "own"])

    def test_the_own_build_starts_anew_when_it_alone_is_over_the_limit(self) -> None:
        (self.folders / "own/target/more").write_bytes(b"x" * 9 * MEGABYTE)
        self.shared(8)
        self.assertEqual(self.built(), ["middle", "new", "old"])

    def test_a_full_disk_frees_other_products_and_then_stops_the_run(self) -> None:
        with self.assertRaisesRegex(mutants_build.DiskShort, "0.0 GB free and the build needs 1"):
            self.shared(100, free=0)
        self.assertEqual(self.built(), ["own"])

    def test_a_product_name_that_is_no_name_deletes_nothing(self) -> None:
        for name in ("", "..", "/", "../outside", "a/b", ".", "A", None, 1):
            with self.subTest(name), self.assertRaisesRegex(SystemExit, "names the build folder"):
                self.shared(1, name)
        (self.folders / "linked").symlink_to(self.outside)
        with self.assertRaisesRegex(SystemExit, "is a link"):
            self.shared(1, "linked")
        self.shared(1)
        self.assertEqual(self.built(), [])
        self.assertEqual(os.listdir(self.outside), ["kept"])


HELPERS = (
    "shared_postgres",
    "mutants_build",
    "mutants_cargo",
    "caught_mutants",
    "mutants_progress",
)
PRODUCT = "tasks"
BUDGET_SECONDS = 30
# Past every budget the tests cut short, before the time ends that the unmutated tests get.
AFTER_THE_BUDGET = BUDGET_SECONDS + 1
ON_A_TEST_CLOCK = """
import os, runpy, select, shutil, subprocess, sys, time
from pathlib import Path

POLL_SECONDS = 0.05


class Clock:
    "Shows the seconds a fake wrote. A wait starts at the time the script read last."

    def __init__(self, seconds):
        self.seconds = seconds
        self.last_read = 0.0

    def monotonic(self):
        self.last_read = float(self.seconds.read_text() or 0)
        return self.last_read

    def poll(self, attempt, timeout):
        ends = None if timeout is None else self.last_read + timeout
        while not (found := attempt()) and (ends is None or self.monotonic() < ends):
            pass
        return found


clock = Clock(Path(os.environ["FAKE_CLOCK"]))
real_select, real_wait = select.select, subprocess.Popen.wait


def select_on_the_clock(readers, writers, errors, timeout=None):
    ready = clock.poll(lambda: real_select(readers, [], [], POLL_SECONDS)[0], timeout)
    return ready or [], [], []


def wait_on_the_clock(process, timeout=None):
    def ended():
        try:
            real_wait(process, POLL_SECONDS)
        except subprocess.TimeoutExpired:
            return False
        return True

    if not clock.poll(ended, timeout):
        raise subprocess.TimeoutExpired(process.args, timeout)
    return process.returncode


os.environ["FAKE_STEP"] = str(os.getpid())
disk = shutil.disk_usage("/")
free = int(os.environ.get("FAKE_FREE_GB", 100)) * 1024**3
shutil.disk_usage = lambda _: disk._replace(free=free)
time.monotonic = clock.monotonic
select.select = select_on_the_clock
subprocess.Popen.wait = wait_on_the_clock
sys.path.insert(0, "scripts")
runpy.run_path("scripts/mutants.py", run_name="__main__")
"""
FAKE_CARGO = """#!INTERPRETER
import fcntl, json, os, re, signal, subprocess, sys, time
from pathlib import Path

plan = json.loads(Path(os.environ["FAKE_PLAN"]).read_text())
arguments = sys.argv[1:]
if arguments == ["mutants", "--version"]:
    print("cargo-mutants " + plan.get("cargo_mutants", "1"))
    sys.exit(0)
if "--list" not in arguments:
    tasks = "--jobserver-tasks"
    given = arguments[arguments.index(tasks) + 1] if tasks in arguments else None
    Path(os.environ["FAKE_CALLS"]).with_name("jobs").write_text(json.dumps(given))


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


def run_until_stopped():
    while os.getppid() == parent:
        time.sleep(0.05)
    with open(os.environ["FAKE_CALLS"], "a") as calls:
        calls.write("orphaned\\n")
    sys.exit(70)


def use_up_the_budget():
    Path(os.environ["FAKE_CLOCK"]).write_text("AFTER_THE_BUDGET")
    run_until_stopped()


def outlive_the_step(file):
    "Writes the mutant again and again, as a cargo-mutants whose parent is gone may do."
    nowhere = os.open(os.devnull, os.O_WRONLY)
    os.dup2(nowhere, 1)
    os.dup2(nowhere, 2)
    lock = (output / "lock.json").open("w")
    if not plan.get("holds_no_lock"):
        fcntl.flock(lock, fcntl.LOCK_EX)
    with open(os.environ["FAKE_CALLS"], "a") as calls:
        calls.write("outlives\\n")
    for _ in range(1200):
        Path(file).write_text("mutated")
        time.sleep(0.05)


built = Path(os.environ["CARGO_TARGET_DIR"], "steps")
built.parent.mkdir(parents=True, exist_ok=True)
done = int(built.read_text()) if built.exists() else 0
if done < plan["builds_cut_short"]:
    built.write_text(str(done + 1))
    use_up_the_budget()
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
        if plan.get("slow_baseline"):
            use_up_the_budget()
        with open(log / "baseline.log", "a") as ended:
            if not plan.get("baseline_runs_no_test"):
                ended.write("        PASS [   0.010s] (1/1) app passes\\n")
            ended.write("*** result: Success\\n")
        baselines.write("run\\n")
        phases = [
            {"phase": "Build", "duration": 0.5},
            {"phase": "Test", "duration": plan.get("baseline_test_seconds", 1)},
        ]
        outcomes.append(
            {
                "scenario": "Baseline",
                "summary": "Success",
                "log_path": "log/baseline.log",
                "phase_results": phases,
            }
        )
        if failed_phase := plan.get("baseline_fails"):
            outcomes[0]["summary"] = "Failure"
            outcomes[0]["phase_results"] = phases[: 1 if failed_phase == "Build" else 2]
        (output / "outcomes.json").write_text(json.dumps({"outcomes": outcomes}))
        if failed_phase:
            sys.exit(4)
patterns = [arguments[i + 1] for i, part in enumerate(arguments) if part == "--re"]
for entry in plan["mutants"]:
    if patterns and not any(re.search(pattern, entry["name"]) for pattern in patterns):
        continue
    if not selected(entry) or entry.get("skipped"):
        continue
    if plan.get("cargo_tests"):
        subprocess.run([os.environ["CARGO"], "nextest", "run"], check=True)
    if entry["ends_budget"]:
        use_up_the_budget()
    if entry.get("outlives"):
        outlive_the_step(entry["file"])
    if clock := entry.get("ends_at"):
        Path(os.environ["FAKE_CLOCK"]).write_text(str(clock))
    if entry["hangs"]:
        if plan.get("kill_cuts_the_outcomes_short"):
            subprocess.run([os.environ["CARGO"], "nextest", "run"], check=True)
            whole = (output / "outcomes.json").read_text()
            (output / "outcomes.json").write_text(whole[: len(whole) // 2])
            with open(os.environ["FAKE_CALLS"], "a") as calls:
                calls.write("cut short\\n")
        run_until_stopped()
    server = Path(os.environ["FAKE_SERVER"])
    used = "role left behind" in server.read_text().rpartition("started")[2]
    if entry.get("leaves_a_role"):
        with server.open("a") as roles:
            roles.write("role left behind\\n")
    if entry.get("caught_only_on_a_used_server") and not used:
        entry = {**entry, "summary": "MissedMutant", "failed_tests": []}
    if entry.get("leaves_the_mutant"):
        Path(entry["file"]).write_text("mutated")
    log = f"{len(outcomes)}.log"
    failed = shown = entry["failed_tests"]
    if plan.get("settings_hide_the_tests") and os.environ.get("NEXTEST_STATUS_LEVEL") != "pass":
        shown = []
    (output / log).write_text(
        entry.get("build_log", "")
        + "".join(f"        FAIL [   0.010s] (1/9) app {test}\\n" for test in shown)
        + "  Cancelling due to test failure: immediately terminating 3 tests still running\\n"
        + "     SIGTERM [   0.010s] (2/9) app cut_short\\n"
        + "     SIGKILL [   0.010s] (3/9) app cut_short_in_its_signal_handler\\n"
        + "        FAIL [   0.010s] (4/9) app cut_short_without_its_container\\n"
    )
    builds = entry["summary"] != "Unviable"
    ended = entry.get("ended", {"Failure": 100 if failed and builds else 101})
    stage = ["--max-fail=1:immediate"] if builds else ["--no-run"]
    outcomes.append(
        {
            "scenario": {"Mutant": mutant(entry)},
            "summary": entry["summary"],
            "log_path": log,
            "phase_results": [
                {
                    "duration": 2,
                    "process_status": ended,
                    "argv": [os.environ["CARGO"], "nextest", "run", *stage],
                }
            ],
        }
    )
    (output / "outcomes.json").write_text(json.dumps({"outcomes": outcomes}))
    with open(os.environ["FAKE_CALLS"], "a") as calls:
        calls.write(entry["name"] + "\\n")
sys.exit(0)
"""
FAKE_TEST_CARGO = """#!INTERPRETER
import json, os, re, signal, sys, time
from pathlib import Path

command = " ".join(sys.argv[1:])
if command == "nextest --version":
    print("cargo-nextest 1")
    sys.exit(0)
with open(os.environ["FAKE_DOCKER_LOG"], "a") as log:
    log.write("cargo " + command + "\\n")
path = os.environ["FAKE_DOCKER"]
state = json.load(open(path))
if "--no-run" not in sys.argv:
    state["containers"] += state.pop("left_by_tests", [])
json.dump(state, open(path, "w"))
plan = json.loads(Path(os.environ["FAKE_PLAN"]).read_text())
if "nextest" in sys.argv:
    chosen = [os.environ.get(name) for name in ("RUSTC_WRAPPER", "CARGO_INCREMENTAL")]
    Path(os.environ["FAKE_BUILDS"]).with_name("compiler").write_text(json.dumps(chosen))
    flags = os.environ.get("CARGO_ENCODED_RUSTFLAGS", "none")
    Path(os.environ["FAKE_BUILDS"]).with_name("flags").write_text(flags)
first_build = "--no-run" in sys.argv and "start" not in Path(os.environ["FAKE_CALLS"]).read_text()
if first_build:
    with open(os.environ["FAKE_BUILDS"], "a") as builds:
        builds.write(Path("crates/app-api/src/routes.rs").read_text().strip() + "\\n")
    built = Path(os.environ["CARGO_TARGET_DIR"], "tests")
    built.parent.mkdir(parents=True, exist_ok=True)
    done = int(built.read_text()) if built.exists() else 0
    if done < plan.get("first_build_cut_short", 0):
        built.write_text(str(done + 1))
        if plan.get("first_build_finishes_crates"):
            unit = built.parent / f"debug/.fingerprint/app-{done}/lib-app.json"
            unit.parent.mkdir(parents=True)
            unit.write_text("{}")
        Path(os.environ["FAKE_CLOCK"]).write_text("AFTER_THE_BUDGET")
        time.sleep(60)
if "--no-run" in sys.argv and not first_build and plan.get("unmutated_build_hangs"):
    Path(os.environ["FAKE_CLOCK"]).write_text("1000")
    time.sleep(60)
build_fails = plan.get("unmutated_build_fails")
if "--no-run" in sys.argv and (build_fails is True or build_fails == "later" and not first_build):
    print("failed to download a dependency")
    sys.exit(101)
if "--no-tests=pass" not in sys.argv:
    sys.exit(0)
alone = "--stress-count" in sys.argv
if alone:
    with open(os.environ["FAKE_SERVER"], "a") as server:
        server.write("unmutated with " + os.environ.get("BAUKIT_TEST_POSTGRES_SERVER_URL", "none") + "\\n")
if "mutated" in Path("crates/app-api/src/routes.rs").read_text():
    sys.exit("the copy still holds a mutant")


def record(call):
    with open(os.environ["FAKE_CALLS"], "a") as calls:
        calls.write(call + "\\n")


clock = Path(os.environ["FAKE_CLOCK"])
stops = []


def stopped(*_):
    record("unmutated tests stopped")
    if not plan.get("unmutated_ignores_stop"):
        sys.exit(100)
    stops.append(True)


def let_the_grace_period_end():
    clock.write_text(str(int(clock.read_text()) + 1000))


def step_runs():
    try:
        os.kill(int(os.environ["FAKE_STEP"]), 0)
    except ProcessLookupError:
        return False
    return True


named = re.findall(r"test\\(=(\\S+)\\)", command)
if plan.get("unmutated_hangs") or len(named) > plan.get("unmutated_tests_in_time", len(named)):
    signal.signal(signal.SIGTERM, stopped)
    if plan.get("unmutated_hangs") == "in time":
        record("unmutated tests hang")
    else:
        clock.write_text("1000")
    while step_runs():
        time.sleep(0.05)
        if stops:
            let_the_grace_period_end()
    sys.exit("the step is gone")
if plan.get("unmutated_build_fails"):
    sys.exit(101)
unstable = plan.get("fail_on_the_fifth_run" if alone else "fail_next_to_others", [])
if "role left behind" in Path(os.environ["FAKE_SERVER"]).read_text().rpartition("started")[2]:
    unstable = [*unstable, *plan.get("fail_on_a_used_server", [])]
turns = int(sys.argv[sys.argv.index("--stress-count") + 1]) if alone else 1
if not alone:
    named = [test for entry in plan["mutants"] for test in entry["failed_tests"]]
status = 0
for turn in range(1, turns + 1):
    for test in named:
        fails = test in unstable and turn == (5 if alone else 1)
        status = 100 if fails else status
        line = f"{'FAIL' if fails else 'PASS':>12} [   0.010s] [{turn}/{turns}] (1/1) app {test}"
        print(line, flush=True)
if not alone and plan.get("others_go_on"):
    signal.signal(signal.SIGTERM, stopped)
    while step_runs():
        time.sleep(0.05)
        clock.write_text(str(float(clock.read_text()) + 0.5))
sys.exit(status)
"""
FAKE_RUSTC = """#!INTERPRETER
import os
print("rustc " + os.environ["FAKE_RUSTC"])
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
elif arguments[0] == "ps":
    for container in state["containers"]:
        print(json.dumps({"ID": container["Id"], "Ports": container.get("Ports", "")}))
elif arguments[0] == "exec":
    with open(os.environ["FAKE_DOCKER_LOG"], "a") as log:
        log.write("sql " + " ".join(sys.stdin.read().split()) + "\\n")
json.dump(state, open(path, "w"))
"""
SERVER_URL = "postgres://postgres:postgres@127.0.0.1:55432/postgres"
FAKE_GATE = f"""#!/bin/sh
[ "$*" = --test-postgres ] || exit 2
trap 'echo removed >> "$FAKE_SERVER"' EXIT
trap 'exit 143' TERM
echo started >> "$FAKE_SERVER"
if [ -f server-hangs ]; then
  echo {AFTER_THE_BUDGET} > "$FAKE_CLOCK"
  cat >/dev/null
fi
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
    **behavior: object,
) -> dict:
    return {
        "name": f"{file}:3:5: replace {name} -> u64 with a.b(1)",
        "file": file,
        "summary": summary,
        "changed": changed,
        "ends_budget": False,
        "hangs": False,
        "failed_tests": ["reliable"],
        **behavior,
    }


class DiffStepTest(unittest.TestCase):
    """Runs the script in a product repository against a cargo that follows a plan.

    `nohup` and a background job of a shell ignore signals, and every child inherits that.
    """

    def setUp(self) -> None:
        for stop, handler in (
            (signal.SIGINT, signal.default_int_handler),
            (signal.SIGHUP, signal.SIG_DFL),
        ):
            self.addCleanup(signal.signal, stop, signal.signal(stop, handler))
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
        for helper in HELPERS:
            shutil.copy(sys.modules[helper].__file__, scripts)
        (scripts / "quality-gate.sh").write_text(FAKE_GATE)
        (self.base / "on_a_test_clock.py").write_text(ON_A_TEST_CLOCK)
        for name in (KERNEL, ROUTES):
            source = self.root / "backend" / name
            source.parent.mkdir(parents=True)
            source.write_text("\n\npub fn f() {}\n")
        (self.root / ".gitignore").write_text(".mutants/\n__pycache__/\n")
        self.budget(BUDGET_SECONDS, BUDGET_SECONDS)
        cargo = self.base / "bin/cargo-mutants"
        cargo.parent.mkdir()
        fake = FAKE_CARGO.replace("AFTER_THE_BUDGET", str(AFTER_THE_BUDGET))
        cargo.write_text(fake.replace("INTERPRETER", sys.executable))
        cargo.chmod(0o755)
        fakes = (("cargo", FAKE_TEST_CARGO), ("docker", FAKE_DOCKER), ("rustc", FAKE_RUSTC))
        for name, script in fakes:
            fake = script.replace("AFTER_THE_BUDGET", str(AFTER_THE_BUDGET))
            (cargo.parent / name).write_text(fake.replace("INTERPRETER", sys.executable))
            (cargo.parent / name).chmod(0o755)
        self.docker({"containers": [], "networks": []})
        self.environment = {
            "PATH": f"{cargo.parent}:{os.environ['PATH']}",
            "HOME": str(self.base),
            "FAKE_PLAN": str(self.base / "plan.json"),
            "FAKE_BUILDS": str(self.base / "builds"),
            "FAKE_CALLS": str(self.base / "calls"),
            "FAKE_RUSTC": "1",
            "FAKE_CLOCK": str(self.base / "clock"),
            "FAKE_SERVER": str(self.base / "server"),
            "FAKE_BASELINES": str(self.base / "baselines"),
            "FAKE_DOCKER": str(self.base / "docker.json"),
            "FAKE_DOCKER_LOG": str(self.base / "docker.log"),
            "PYTHONDONTWRITEBYTECODE": "1",
            "BAUKIT_GATE_LOG_DIR": str(self.logs),
            "BAUKIT_GATE_COUNTS": str(self.base / "counts"),
        }
        self.shared = self.base / ".cache/baukit/mutants" / PRODUCT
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

    def budget(self, first_run: int, later: int, build: int = BUDGET_SECONDS) -> None:
        (self.root / "baukit.toml").write_text(
            f'[app]\nname = "{PRODUCT}"\n'
            f"[quality.mutants_budget_seconds]\nbuild = {build}\nfirst_run = {first_run}\n"
            f"later = {later}\n"
        )

    def plan(self, *entries: dict, builds_cut_short: int = 0, **settings: object) -> None:
        plan = {"mutants": entries, "builds_cut_short": builds_cut_short, **settings}
        (self.base / "plan.json").write_text(json.dumps(plan))

    @contextlib.contextmanager
    def start(self, *arguments: str) -> Iterator[subprocess.Popen]:
        """The running step. A check that fails kills it, so the exit does not wait for its end."""
        (self.base / "calls").write_text("")
        (self.base / "clock").write_text("0")
        (self.base / "counts").unlink(missing_ok=True)
        (self.logs / "mutants.no-store").unlink(missing_ok=True)
        script = str(self.base / "on_a_test_clock.py")
        command = (
            arguments if arguments[:1] == ("build",) else ("diff", "--base", "HEAD", *arguments)
        )
        with subprocess.Popen(
            [sys.executable, script, *command],
            cwd=self.root,
            env=self.environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        ) as process:
            try:
                yield process
            except BaseException:
                process.kill()
                raise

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
        return json.loads((self.shared / "timing.json").read_text())

    def builds(self) -> list[str]:
        return (self.base / "builds").read_text().splitlines()

    def not_tested(self) -> str | None:
        """The reason the step gives the gate for having tested nothing."""
        counts = self.base / "counts"
        lines = counts.read_text().splitlines() if counts.exists() else []
        reasons = [line.partition(" ")[2] for line in lines if line.startswith("untested ")]
        self.assertEqual(self.not_stored(), bool(reasons))
        return reasons[0] if reasons else None

    def use_another_checkout(self) -> None:
        other = self.base / "other-checkout"
        self.git("worktree", "add", "-q", "--detach", str(other))
        self.root = other

    def not_stored(self) -> bool:
        return (self.logs / "mutants.no-store").exists()

    def test_a_gate_script_that_the_tests_run_does_not_count_for_the_step(self) -> None:
        counts = self.base / "counts"
        self.plan(planned("caught", changed=True))
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("checked 1 mutants\n", counts.read_text())
        self.assertNotIn("gate script", counts.read_text())
        self.assertNotIn("partial ", counts.read_text())

    def test_a_partial_run_writes_a_partial_count_record(self) -> None:
        counts = self.base / "counts"
        self.plan(
            planned("first", changed=True),
            planned("second", changed=True, ends_budget=True),
            planned("third", changed=True),
        )
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("partial tested 1, 2 left for the next run\n", counts.read_text())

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
        for cut_short, tested, left in (("c", ["a", "b"], 2), ("", ["c", "d"], 0)):
            self.plan(*(planned(name, ends_budget=name == cut_short) for name in "abcd"))
            status, output = self.step()
            self.assertEqual((status, self.mutated()), (0, tested), output)
            self.assertIn(f"{left} left", output)
        self.assertEqual(self.timing()["seconds_per_mutant"], 2)
        self.step()
        self.assertEqual(self.mutated()[0], "a")

    def recorded(self) -> str:
        path = self.root / ".mutants/progress.json"
        stored = json.loads(path.read_text())["verdicts"] if path.exists() else {}
        return " ".join(key for key, inputs in stored.items() if inputs)

    def listed_survivors(self) -> list[str]:
        path = self.root / ".mutants/survivors.json"
        stored = json.loads(path.read_text()) if path.exists() else []
        return [entry["name"].split()[2] for entry in stored]

    def test_a_test_that_also_fails_without_the_mutant_catches_nothing(self) -> None:
        unstable = "fails_on_the_fifth_run"
        self.plan(
            planned("route", failed_tests=(unstable,), changed=True),
            planned("both", failed_tests=(unstable, "reliable"), changed=True),
            fail_on_the_fifth_run=[unstable],
        )
        for arguments in ((), ("--no-budget",)):
            with self.subTest(arguments=arguments):
                status, output = self.step(*arguments)
                self.assertEqual(status, 1, output)
                self.assertIn(f"fails without a mutant too: app {unstable}", output)
                self.assertIn(f"pass without the mutant: {ROUTES}:3:5: replace route", output)
                self.assertNotIn(f"without the mutant: {ROUTES}:3:5: replace both", output)
                self.assertNotIn("replace route", self.recorded())
                self.assertNotIn("cut_short", " ".join(self.docker_calls()))
        self.assertIn("replace both", self.recorded())

    def test_a_test_that_fails_only_next_to_the_others_catches_nothing(self) -> None:
        self.plan(planned("route", failed_tests=("quiet",)), fail_next_to_others=["quiet"])
        status, output = self.step()
        self.assertEqual((status, self.recorded()), (1, ""), output)
        self.assertIn("fails without a mutant too: app quiet", output)

    def test_the_run_next_to_the_others_ends_with_the_results_it_is_for(self) -> None:
        for unstable, expected in ((["reliable"], 1), ([], 0)):
            with self.subTest(unstable=unstable):
                self.docker({"containers": [], "networks": []})
                self.plan(planned("route"), others_go_on=True, fail_next_to_others=unstable)
                status, output = self.step()
                self.assertEqual(status, expected, output)
                self.assertEqual("replace route" in self.recorded(), not unstable)
                self.assertIn("unmutated tests stopped", self.calls())
                self.assertNotIn("no time left", output)
                self.assertLess(float((self.base / "clock").read_text()), BUDGET_SECONDS)

    def test_nextest_settings_that_hide_a_failure_do_not_hide_what_caught_a_mutant(self) -> None:
        self.plan(planned("route"), settings_hide_the_tests=True)
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("replace route", self.recorded())

    def test_a_failure_without_a_readable_test_is_no_verdict_and_fails_the_run(self) -> None:
        self.plan(planned("route", failed_tests=("not a test name",)))
        status, output = self.step()
        self.assertEqual((status, self.recorded()), (1, ""), output)
        self.assertNotIn("the unmutated tests failed", output)

    def test_the_check_runs_on_a_copy_without_the_last_mutant(self) -> None:
        self.plan(planned("route", leaves_the_mutant=True))
        status, output = self.step()
        self.assertEqual(status, 0, output)

    def test_a_verdict_of_an_earlier_format_does_not_count(self) -> None:
        self.plan(planned("route"), planned("fee", KERNEL))
        digest = hashlib.sha256((self.root / "backend" / ROUTES).read_bytes()).hexdigest()
        stored = {"tested": [f"2 {digest} {planned('route')['name']}"], "empty_runs": 0}
        (self.root / ".mutants").mkdir()
        (self.root / ".mutants/progress.json").write_text(json.dumps(stored))
        self.step()
        self.assertEqual(self.mutated(), ["route", "fee"])

    def kill_during(self, condition: Callable[[], bool], stop: signal.Signals) -> None:
        with self.start() as process:
            self.wait_for(condition)
            process.send_signal(stop)
            process.communicate(timeout=60)

    def test_a_killed_run_continues_at_the_next_mutant_and_keeps_its_survivors(self) -> None:
        batch = [
            planned("missed", summary="MissedMutant"),
            planned("caught"),
            planned("unbuilt", summary="Unviable"),
            planned("slow", summary="Timeout"),
        ]
        for stop in (signal.SIGKILL, signal.SIGTERM):
            for cut_short in (False, True):
                with self.subTest(stop=stop.name, cut_short=cut_short):
                    shutil.rmtree(self.root / ".mutants", ignore_errors=True)
                    self.plan(
                        *batch,
                        planned("next", hangs=True),
                        planned("last"),
                        kill_cuts_the_outcomes_short=cut_short,
                    )
                    done = "cut short" if cut_short else f"{ROUTES}:3:5: replace slow"
                    self.kill_during(
                        lambda done=done: any(call.startswith(done) for call in self.calls()), stop
                    )
                    self.plan(*batch, planned("next"), planned("last"))
                    status, output = self.step()
                    self.assertEqual(
                        (status, self.mutated()), (0, ["next", "last", "caught"]), output
                    )
                    self.assertIn("0 left", output)
                    self.assertEqual(self.listed_survivors(), ["missed"])
                    for name in ("missed", "unbuilt", "slow", "caught"):
                        self.assertIn(f"replace {name}", self.recorded())
                    if stop is signal.SIGKILL:
                        self.assertIn("survived backend", output)
                        self.assertIn("mutants: tested 5 in", output)

    def test_a_kernel_survivor_of_a_killed_run_fails_the_next_one(self) -> None:
        self.plan(planned("fee", KERNEL, "MissedMutant"), planned("tax", KERNEL, hangs=True))
        self.kill_during(lambda: self.mutated() == ["fee"], signal.SIGKILL)
        self.plan(planned("fee", KERNEL, "MissedMutant"), planned("tax", KERNEL))
        status, output = self.step()
        self.assertEqual((status, output.count("BLOCKS")), (1, 1), output)

    def test_a_result_of_a_killed_run_on_other_inputs_is_no_verdict(self) -> None:
        self.plan(planned("missed", summary="MissedMutant"), planned("next", hangs=True))
        self.kill_during(lambda: self.mutated() == ["missed"], signal.SIGKILL)
        (self.root / "backend/tests.rs").write_text("// a new test\n")
        self.plan(planned("missed"), planned("next"))
        self.assertEqual(self.step()[0], 0)
        self.assertEqual(self.mutated(), ["next", "missed"])
        self.assertEqual(self.listed_survivors(), [])

    def test_a_file_that_changes_during_the_run_leaves_no_verdict(self) -> None:
        self.plan(planned("missed", summary="MissedMutant"), planned("next", hangs=True))
        with self.start() as process:
            self.wait_for(lambda: self.mutated() == ["missed"])
            (self.root / "backend/tests.rs").write_text("// a new test\n")
            process.send_signal(signal.SIGTERM)
            output, _ = process.communicate(timeout=60)
        self.assertEqual((self.recorded(), self.listed_survivors()), ("", ["missed"]), output)
        self.assertIn("backend/tests.rs changed during the run", output)

    def test_a_verdict_counts_only_for_the_same_code_tests_and_tools(self) -> None:
        entries = (planned("a", changed=True), planned("fee", KERNEL))
        self.plan(*entries)
        self.step()
        self.plan(*entries, planned("new", KERNEL))
        self.step()
        self.assertEqual(self.mutated(), ["new"])
        (self.root / "backend/tests.rs").write_text("// a new test\n")
        self.step()
        self.assertEqual(self.mutated(), ["a", "fee", "new"])
        self.plan(*entries, planned("new", KERNEL), planned("newer", KERNEL), cargo_mutants="2")
        self.step()
        self.assertEqual(self.mutated(), ["a", "newer", "fee", "new"])

    def test_a_survivor_stays_listed_until_a_test_catches_it_or_its_code_goes(self) -> None:
        missed = [planned(name, summary="MissedMutant") for name in ("a", "b", "c")]
        self.plan(*missed)
        status, output = self.step()
        self.assertEqual((status, self.listed_survivors()), (0, ["a", "b", "c"]), output)
        self.assertIn(".mutants/survivors.json lists 3 survivors", output)
        self.plan(planned("a"), missed[1], planned("c", ends_budget=True))
        self.step()
        self.assertEqual(self.listed_survivors(), ["b", "c"])
        self.plan(planned("a"), missed[1])
        self.step()
        self.assertEqual(self.listed_survivors(), ["b"])
        self.plan(planned("a"), planned("b", changed=True))
        self.assertEqual(self.step("--no-budget")[0], 0)
        self.assertEqual(self.listed_survivors(), [])

    def first(self, *names: str) -> None:
        self.budget(BUDGET_SECONDS, BUDGET_SECONDS)
        settings = self.root / "baukit.toml"
        listed = f"quality.mutants_first = {json.dumps(names)}\n"
        settings.write_text(listed + settings.read_text())

    def test_the_listed_files_go_before_the_rest_and_after_the_changed_lines(self) -> None:
        self.first(f"backend/{KERNEL}")
        self.plan(planned("rest"), planned("changed", changed=True), planned("fee", KERNEL))
        status, output = self.step()
        self.assertEqual((status, self.mutated()), (0, ["changed", "fee", "rest"]), output)
        self.plan(
            planned("rest"),
            planned("fee", KERNEL),
            planned("tax", KERNEL),
            planned("due", KERNEL, ends_budget=True),
        )
        self.assertIn("1 left, 0 of them in changed lines", self.step()[1])

    def test_a_listed_file_that_does_not_exist_is_refused(self) -> None:
        self.plan(planned("a"))
        for name in ("backend/gone.rs", "baukit.toml", "backend/crates"):
            self.first(name)
            status, output = self.step()
            self.assertEqual((status, self.calls()), (1, []), output)
            self.assertIn(f"quality.mutants_first: {name} is no file under backend/", output)

    def test_runs_with_the_baseline_test_the_unmutated_code_once(self) -> None:
        entries = (planned("a", changed=True), planned("b"), planned("fee", KERNEL))
        for cut_short, expected in (("b", ["run", "skip"]), ("", ["skip", "skip"])):
            self.plan(*({**e, "ends_budget": f" {cut_short} " in e["name"]} for e in entries))
            self.assertEqual(self.step("--baseline")[0], 0)
            self.assertEqual([line.split()[0] for line in self.baselines()], expected)
        (self.root / "backend/tests.rs").write_text("// a new test\n")
        self.step("--baseline")
        self.assertEqual([line.split()[0] for line in self.baselines()], ["run", "skip", "skip"])

    def test_a_baseline_that_fails_is_run_again(self) -> None:
        for phase in ("Build", "Test"):
            self.plan(planned("a"), baseline_fails=phase)
            status, output = self.step("--baseline")
            self.assertEqual((status, self.baselines(), self.recorded()), (1, ["run"], ""), output)

    def test_only_one_run_uses_the_state_at_a_time(self) -> None:
        self.plan(planned("slow", hangs=True))
        with self.start() as process:
            self.wait_for(lambda: self.calls() == ["start"])
            second = subprocess.run(
                [sys.executable, "scripts/mutants.py", "diff", "--base", "HEAD"],
                cwd=self.root,
                env=self.environment,
                capture_output=True,
                text=True,
                check=False,
            )
            process.send_signal(signal.SIGTERM)
            process.communicate(timeout=60)
        self.assertEqual(second.returncode, 1)
        self.assertIn("another mutation run uses", second.stderr)

    def test_a_build_that_ran_out_of_memory_is_no_verdict_and_fails_the_run(self) -> None:
        for cause in (
            "  process didn't exit successfully: `rustc --crate-name app` (signal: 9, SIGKILL: kill)",
            "error: linking with `cc` failed: signal: 9 (SIGKILL)",
            "  = note: collect2: fatal error: ld terminated with signal 9 [Killed]",
            "rustc-LLVM ERROR: out of memory",
            "memory allocation of 1048576 bytes failed",
        ):
            for summary in ("CaughtMutant", "Unviable"):
                with self.subTest(cause=cause, summary=summary):
                    shutil.rmtree(self.root / ".mutants", ignore_errors=True)
                    killed = planned(
                        "route", summary=summary, failed_tests=(), build_log=f"{cause}\n"
                    )
                    self.plan(killed, planned("other"))
                    status, output = self.step()
                    self.assertEqual(status, 1, output)
                    self.assertIn("its build ran out of memory", output)
                    self.assertNotIn("replace route", self.recorded())
                    self.assertIn("replace other", self.recorded())

    def test_an_interrupted_check_keeps_no_caught_mutant(self) -> None:
        self.plan(planned("route"), unmutated_hangs="in time")
        for stop in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            with self.subTest(stop.name), self.start() as process:
                self.wait_for(lambda: self.calls()[-1:] == ["unmutated tests hang"])
                process.send_signal(stop)
                process.communicate(timeout=60)
                self.assertEqual((process.returncode, self.recorded()), (130, ""))
                self.assertEqual(self.calls()[-1], "unmutated tests stopped")

    def test_a_check_that_ignores_the_stop_is_killed(self) -> None:
        self.plan(planned("route"), unmutated_hangs=True, unmutated_ignores_stop=True)
        status, output = self.step()
        self.assertEqual((status, self.recorded()), (0, ""), output)
        self.assertEqual(self.calls()[-1], "unmutated tests stopped")

    def test_unmutated_code_without_a_test_gives_no_mutant_a_verdict(self) -> None:
        self.plan(planned("route", changed=True), baseline_runs_no_test=True)
        status, output = self.step("--no-budget")
        self.assertEqual(status, 1, output)
        self.assertIn("the unmutated run ran no test", output)

    def test_a_failed_build_catches_only_when_the_unmutated_code_builds(self) -> None:
        self.plan(planned("route", failed_tests=()), unmutated_build_fails="later")
        status, output = self.step()
        self.assertEqual((status, self.recorded()), (1, ""), output)
        self.plan(planned("route", failed_tests=()))
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("replace route", self.recorded())

    def stored(self, name: str) -> bytes | None:
        path = self.root / ".mutants" / name
        return path.read_bytes() if path.exists() else None

    def unmutated_builds(self) -> int:
        """The builds without a mutant after the one that each step starts with."""
        return sum("--no-run" in call for call in self.docker_calls()) - len(self.builds())

    def test_a_build_that_could_not_start_gives_no_mutant_a_verdict(self) -> None:
        self.plan(planned("route"))
        self.assertEqual(self.step()[0], 0)
        progress = self.stored("progress.json")
        unbuilt = [
            planned(name, KERNEL, "Unviable", ended={"Failure": 102}) for name in ("fee", "tax")
        ]
        self.plan(planned("route"), *unbuilt)
        status, output = self.step()
        self.assertEqual((status, self.stored("progress.json")), (1, progress), output)
        self.assertIn("2 mutants get no verdict, their build or test run exited 102", output)
        self.assertIn(f"{self.root.resolve()}/.mutants/budget/mutants.out/0.log", output)
        self.assertEqual(self.mutated(), ["fee", "tax"])

    def test_mutants_that_do_not_build_need_an_unmutated_build_that_works(self) -> None:
        self.plan(planned("route"))
        self.assertEqual(self.step()[0], 0)
        progress = self.stored("progress.json")
        unviable = [planned(name, KERNEL, "Unviable") for name in ("fee", "tax")]
        self.plan(planned("route"), *unviable, unmutated_build_fails="later")
        status, output = self.step()
        self.assertEqual((status, self.stored("progress.json")), (1, progress), output)
        self.assertIn("the unmutated code does not build", output)
        self.assertIn("failed to download a dependency", output)
        self.assertIn(f"{self.root.resolve()}/.mutants/budget/unmutated.log", output)
        self.plan(planned("route"), *unviable)
        status, output = self.step()
        self.assertEqual((status, self.unmutated_builds()), (0, 2), output)
        self.assertIn("replace fee", self.recorded())
        self.assertIn("replace tax", self.recorded())

    def test_a_finished_round_stays_recorded_when_the_next_run_fails(self) -> None:
        self.plan(planned("route"))
        self.assertEqual(self.step()[0], 0)
        progress = self.stored("progress.json")
        self.plan(planned("route", summary="Unviable"), unmutated_build_fails="later")
        status, output = self.step()
        self.assertEqual((status, self.stored("progress.json")), (1, progress), output)

    def test_only_the_mutants_after_the_last_build_that_worked_need_an_unmutated_build(
        self,
    ) -> None:
        proven = [planned("a", summary="Unviable"), planned("b", summary="MissedMutant")]
        self.plan(*proven, unmutated_build_fails="later")
        status, output = self.step()
        self.assertEqual((status, self.unmutated_builds()), (0, 0), output)
        (self.root / ".mutants/progress.json").unlink()
        self.plan(*proven, planned("c", summary="Unviable"), unmutated_build_fails="later")
        status, output = self.step()
        self.assertEqual((status, self.unmutated_builds()), (1, 1), output)
        self.assertIn("replace a", self.recorded())
        self.assertNotIn("replace c", self.recorded())

    def test_mutants_that_do_not_compile_are_no_verdict_but_leave_room_for_the_next(self) -> None:
        unviable = [planned(name, summary="Unviable") for name in "abc"]
        for tested, expected in (("a", 0), ("b", 1)):
            stops = "b" if tested == "a" else "c"
            self.plan(
                *({**entry, "ends_budget": f" {stops} " in entry["name"]} for entry in unviable)
            )
            status, output = self.step()
            self.assertEqual((status, self.mutated()), (expected, [tested]), output)
            self.assertIn("; 1 mutants did not compile", self.not_tested())
        self.plan(*unviable)
        self.assertEqual(self.step()[0], 0)
        self.assertEqual(self.not_tested(), "none of the 1 mutants of this run compiles")

    def test_mutants_whose_check_ran_out_of_time_go_behind_the_untested(self) -> None:
        self.plan(
            planned("a", summary="Unviable"),
            planned("b", ends_budget=True),
            unmutated_build_hangs=True,
        )
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("; 1 mutants did not compile", self.not_tested())
        self.plan(planned("a", summary="Unviable"), planned("b"))
        self.assertEqual(self.step()[0], 0)
        self.assertEqual(self.mutated(), ["b", "a"])

    def test_an_end_that_says_nothing_about_the_mutant_is_no_verdict(self) -> None:
        for ended, cause in (
            ({"Failure": 4}, "exited 4"),
            ({"Failure": 102}, "exited 102"),
            ({"Failure": 104}, "exited 104 because nextest could not list the tests"),
            ({"Failure": 105}, "exited 105 because a nextest setup script failed"),
            ({"Signalled": 9}, "ended by a signal"),
        ):
            with self.subTest(ended=ended):
                shutil.rmtree(self.root / ".mutants", ignore_errors=True)
                summary = "Failure" if "Signalled" in ended else "CaughtMutant"
                route = planned("route", summary=summary, ended=ended, failed_tests=())
                self.plan(route, planned("other"))
                status, output = self.step()
                self.assertEqual((status, self.mutated()), (1, ["route", "other"]), output)
                self.assertIn("1 mutants get no verdict", output)
                self.assertIn(cause, output)
                self.assertIn("replace other", self.recorded())
                self.plan(planned("route"), planned("other"))
                self.assertEqual((self.step()[0], self.mutated()), (0, ["route"]))

    def test_a_batch_without_any_result_fails_the_run(self) -> None:
        self.plan(planned("route"), planned("other", skipped=True))
        status, output = self.step()
        self.assertEqual((status, self.calls().count("start")), (1, 2), output)
        self.assertIn("cargo-mutants gave none of 1 mutants a result", output)

    def test_unmutated_code_that_fails_leaves_the_stored_state_as_it_was(self) -> None:
        self.plan(planned("route", changed=True))
        self.assertEqual((self.step()[0], self.step("--no-budget")[0]), (0, 0))
        stored = [self.stored("baseline.json"), self.stored("progress.json")]
        for phase, cause in (("Build", "does not build"), ("Test", "fails its tests")):
            with self.subTest(phase):
                self.plan(planned("route", changed=True), baseline_fails=phase)
                status, output = self.step("--no-budget")
                self.assertEqual(status, 1, output)
                self.assertIn(f"the unmutated code {cause}", output)
                self.assertIn(
                    f"{self.root.resolve()}/.mutants/diff/mutants.out/log/baseline.log", output
                )
        self.plan(
            planned("route", failed_tests=("unstable",), changed=True),
            fail_on_the_fifth_run=["unstable"],
            baseline_test_seconds=9,
        )
        self.assertEqual(self.step("--no-budget")[0], 1)
        self.assertEqual([self.stored("baseline.json"), self.stored("progress.json")], stored)

    def test_an_interrupted_run_keeps_no_mutant_whose_failed_build_is_unproven(self) -> None:
        self.plan(
            planned("a", summary="MissedMutant"),
            planned("b", summary="Unviable"),
            planned("c", hangs=True),
        )
        with self.start() as process:
            self.wait_for(lambda: len(self.mutated()) == 2)
            process.send_signal(signal.SIGTERM)
            process.communicate(timeout=60)
        self.assertIn("replace a", self.recorded())
        self.assertNotIn("replace b", self.recorded())

    def test_a_check_that_runs_out_of_time_keeps_no_caught_mutant(self) -> None:
        self.plan(planned("route"), unmutated_hangs=True)
        status, output = self.step()
        self.assertEqual((status, self.recorded()), (0, ""), output)
        self.assertIn("no time left to run the failed tests without a mutant", output)
        self.assertIn("1 caught but not confirmed", self.not_tested())

    def test_a_catch_that_only_the_used_server_caused_never_counts(self) -> None:
        mutants_of_the_run = (
            planned("a", leaves_a_role=True),
            planned("b", failed_tests=["creates_role"], caught_only_on_a_used_server=True),
        )
        self.plan(*mutants_of_the_run, unmutated_hangs=True)
        self.assertEqual((self.step()[0], self.recorded()), (0, ""))
        self.plan(*mutants_of_the_run, fail_on_a_used_server=["creates_role"])
        status, output = self.step()
        self.assertEqual((status, self.mutated()), (1, ["a"]), output)
        self.assertIn("fails without a mutant too: app creates_role", output)
        self.assertNotIn("replace b", self.recorded())
        self.assertEqual((self.step()[0], self.mutated()), (0, ["b"]))
        self.assertEqual(self.listed_survivors(), ["b"])

    def test_runs_without_time_for_the_check_of_all_mutants_still_get_through(self) -> None:
        self.plan(
            *(planned(name, failed_tests=[f"test_{name}"], changed=True) for name in "abcd"),
            planned("rest", KERNEL, failed_tests=["test_rest"]),
            unmutated_tests_in_time=1,
        )
        for _ in range(8):
            status, output = self.step()
            self.assertEqual(status, 0, output)
            if "; 0 left" in output:
                break
        self.assertIn("; 0 left", output)
        for name in ("a", "b", "c", "d", "rest"):
            self.assertIn(f"replace {name}", self.recorded())

    def test_a_check_that_runs_out_of_time_stops_its_tests_when_interrupts_are_ignored(
        self,
    ) -> None:
        """A shell starts a background job with SIGINT ignored, and every child inherits that."""
        self.addCleanup(signal.signal, signal.SIGINT, signal.getsignal(signal.SIGINT))
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        self.plan(planned("route"), unmutated_hangs=True)
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertEqual(self.calls()[-1], "unmutated tests stopped")

    def test_the_mutants_of_a_changed_file_go_before_those_that_only_lost_their_verdict(
        self,
    ) -> None:
        self.plan(planned("a"), planned("fee", KERNEL))
        self.step()
        (self.root / "backend" / KERNEL).write_text("\n\npub fn f() { g() }\n")
        self.step()
        self.assertEqual(self.mutated(), ["fee", "a"])

    def test_the_first_run_budget_lasts_until_a_mutant_was_tested(self) -> None:
        self.budget(2, 1)
        self.plan(planned("a"), builds_cut_short=1)
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("testing for up to 2 s", output)
        self.assertRegex(self.not_tested(), r"^no mutant got a verdict in \d+ s after the")
        self.assertFalse((self.shared / "timing.json").exists())
        status, output = self.step()
        self.assertIn("testing for up to 2 s", output)
        self.assertEqual((status, self.mutated()), (0, ["a"]), output)
        self.assertIsNone(self.not_tested())
        self.assertIn("testing for up to 1 s", self.step()[1])

    def test_the_second_run_in_a_row_without_a_mutant_fails(self) -> None:
        for slow, help_with in (
            ({"builds_cut_short": 3}, "`python3 scripts/mutants.py diff --budget 1800` once"),
            ({"first_build_cut_short": 3}, "the build is too short for this computer. Raise build"),
        ):
            with self.subTest(slow):
                shutil.rmtree(self.shared, ignore_errors=True)
                self.plan(planned("a"), **slow)
                for expected in (0, 1, 1):
                    status, output = self.step()
                    self.assertEqual(status, expected, output)
                    self.assertEqual("runs in a row on this host" in output, bool(expected))
                    self.assertEqual(help_with in output.splitlines()[-1], bool(expected))
                    self.assertRegex(self.not_tested(), "no mutant got a verdict|finished no crate")
                self.assertEqual(self.step()[0], 0)
                self.assertIsNone(self.not_tested())

    def test_the_build_of_the_tests_takes_none_of_the_budget_and_goes_on_in_any_checkout(
        self,
    ) -> None:
        self.plan(planned("a", changed=True), first_build_cut_short=1)
        status, output = self.step()
        self.assertEqual((status, self.calls()), (0, []), output)
        self.assertEqual(self.not_tested(), "the build of the tests finished no crate in 30 s")
        self.use_another_checkout()
        status, output = self.step()
        self.assertEqual((status, self.mutated()), (0, ["a"]), output)
        self.assertFalse((self.root / ".mutants/target").exists())

    def test_a_build_that_got_further_is_no_empty_run(self) -> None:
        self.plan(planned("a"), first_build_cut_short=3, first_build_finishes_crates=True)
        for _ in range(3):
            status, output = self.step()
            self.assertEqual((status, self.calls()), (0, []), output)
            self.assertIn("did not finish in 30 s; it got 1 steps further", self.not_tested())
        self.plan(planned("a"), first_build_cut_short=5)
        self.assertEqual([self.step()[0], self.step()[0]], [0, 1])
        self.assertIn("finished no crate", self.not_tested())

    def test_a_build_that_ran_out_of_memory_leaves_the_next_try_the_rest_of_its_time(self) -> None:
        self.plan(planned("a"))
        self.environment["BAUKIT_GATE_LOST_SECONDS"] = str(BUDGET_SECONDS)
        status, output = self.step()
        self.assertEqual((status, self.calls()), (0, []), output)
        self.assertIn(f"in {BUDGET_SECONDS} s", self.not_tested())
        self.environment["BAUKIT_GATE_LOST_SECONDS"] = "1"
        status, output = self.step()
        self.assertEqual((status, self.mutated()), (0, ["a"]), output)

    def test_a_build_without_a_limit_ends_the_row_of_empty_runs(self) -> None:
        self.plan(planned("a"), first_build_cut_short=1)
        self.step()
        self.assertEqual(self.step("build")[0], 0)
        self.assertEqual(self.calls(), [])
        self.plan(planned("a"), builds_cut_short=1)
        self.assertEqual(self.step()[0], 0)

    def test_tests_that_do_not_build_fail_the_run(self) -> None:
        self.plan(planned("a"), unmutated_build_fails=True)
        status, output = self.step()
        self.assertEqual((status, self.calls()), (1, []), output)
        self.assertIn("failed to download a dependency", output)
        self.assertIn(f"exit 101, so no mutant was tested; the run fails. Log: {self.root}", output)

    def test_a_run_goes_on_past_its_budget_until_one_mutant_was_tested(self) -> None:
        self.budget(BUDGET_SECONDS, 1)
        self.plan(planned("a"))
        self.step()
        (self.root / "backend/tests.rs").write_text("// a new test\n")
        self.plan(planned("b", ends_at=5), planned("c", hangs=True))
        status, output = self.step()
        self.assertEqual((status, self.mutated()), (0, ["b"]), output)
        self.assertIsNone(self.not_tested())

    def test_a_run_beside_another_one_of_the_product_tests_nothing_and_is_no_empty_run(
        self,
    ) -> None:
        self.plan(planned("slow", hangs=True))
        first = self.root
        with self.start() as process:
            self.wait_for(lambda: self.calls() == ["start"])
            self.use_another_checkout()
            for _ in range(2):
                command = [sys.executable, "scripts/mutants.py", "diff", "--base", "HEAD"]
                second = subprocess.run(
                    command,
                    cwd=self.root,
                    env=self.environment,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(second.returncode, 0, second.stderr)
                self.assertRegex(self.not_tested(), "another gate of this product runs mutants")
            self.assertFalse((self.shared / "empty-runs.json").exists())
            process.send_signal(signal.SIGTERM)
            process.communicate(timeout=60)
        self.root = first
        self.assertEqual(self.calls(), ["start"])

    def test_a_killed_run_leaves_no_mutated_code_to_the_next_one(self) -> None:
        for holds_no_lock in (False, True):
            with self.subTest(holds_no_lock=holds_no_lock):
                first = self.root
                self.plan(planned("a", outlives=True), holds_no_lock=holds_no_lock)
                self.kill_during(lambda: self.calls()[-1:] == ["outlives"], signal.SIGKILL)
                self.use_another_checkout()
                source = self.root / "backend" / ROUTES
                source.write_text("\n\npub fn of_the_other_checkout() {}\n")
                self.plan(planned("a"))
                status, output = self.step()
                self.assertEqual((status, self.mutated()), (0, ["a"]), output)
                self.assertIn("that a killed run left behind", output)
                self.assertEqual(self.builds()[-1], "pub fn of_the_other_checkout() {}")
                copied = self.shared / "tree/backend" / ROUTES
                self.assertEqual(copied.read_text(), source.read_text())
                shutil.rmtree(self.root)
                self.root = first
                self.git("worktree", "prune")

    def test_files_that_were_cut_short_count_as_missing(self) -> None:
        self.plan(planned("a", changed=True))
        self.assertEqual((self.step()[0], self.step("--no-budget")[0]), (0, 0))
        for name in ("timing.json", "baseline.json"):
            (self.shared / name).write_text((self.shared / name).read_text()[:20])
        (self.shared / "empty-runs.json").write_text('{"ru')
        (self.shared / "running.json").write_text("")
        self.baselines()
        status, output = self.step()
        self.assertEqual((status, self.mutated()), (0, ["a"]), output)
        self.assertEqual(self.baselines(), ["skip --timeout 20"])

    def test_a_new_compiler_empties_the_kept_build(self) -> None:
        self.plan(planned("a"))
        built = self.shared / "target/built"
        self.step()
        built.touch()
        self.step()
        self.assertTrue(built.exists())
        self.environment["FAKE_RUSTC"] = "2"
        self.assertEqual(self.step()[0], 0)
        self.assertFalse(built.exists())

    def test_another_compiler_wrapper_empties_the_kept_build(self) -> None:
        self.plan(planned("a"))
        built = self.shared / "target/deps/built"
        self.environment["RUSTC_WRAPPER"] = "/one/kache"
        self.step()
        built.parent.mkdir()
        built.touch(0o444)
        built.parent.chmod(0o555)
        self.environment["RUSTC_WRAPPER"] = "/two/kache"
        self.step()
        self.assertTrue(built.exists())
        self.environment["RUSTC_WRAPPER"] = ""
        self.assertEqual(self.step()[0], 0)
        self.assertFalse(built.exists())

    def test_a_build_without_a_mutant_has_the_compiler_flags_of_cargo_mutants(self) -> None:
        self.plan(planned("a"))
        settings = self.root / "backend/.cargo/mutants.toml"
        settings.parent.mkdir(parents=True)
        capped = "cap_lints = true\n"
        for text, given, expected in (
            ("", {}, "none"),
            (capped, {}, "--cap-lints=warn"),
            (capped, {"RUSTFLAGS": "-C  debuginfo=0"}, "-C\x1fdebuginfo=0\x1f--cap-lints=warn"),
            (
                capped,
                {"RUSTFLAGS": "-Dwarnings", "CARGO_ENCODED_RUSTFLAGS": "-C\x1flto=no"},
                "-C\x1flto=no\x1f--cap-lints=warn",
            ),
        ):
            with self.subTest(settings=text, given=given):
                settings.write_text(text)
                for name in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"):
                    self.environment.pop(name, None)
                self.environment |= given
                self.assertEqual(self.step("build")[0], 0)
                self.assertEqual((self.base / "flags").read_text(), expected)

    def test_the_builds_of_mutants_start_no_more_jobs_than_cargo_may(self) -> None:
        self.plan(planned("a", changed=True))
        limits = (({}, None), ({"CARGO_BUILD_JOBS": "3"}, "2"), ({"CARGO_BUILD_JOBS": "1"}, "0"))
        for given, expected in limits:
            with self.subTest(given=given):
                self.environment.pop("CARGO_BUILD_JOBS", None)
                self.environment |= given
                status, output = self.step("--no-budget")
                self.assertEqual(status, 0, output)
                self.assertEqual(json.loads((self.base / "jobs").read_text()), expected)

    def test_a_run_without_a_wrapper_in_the_environment_takes_the_one_of_the_gate(self) -> None:
        self.plan(planned("a"))
        programs = Path(self.environment["PATH"].split(":")[0])
        self.environment["PATH"] = f"{programs}:/usr/bin:/bin"
        self.environment.pop("CARGO_INCREMENTAL", None)
        sccache, kache = str(programs / "sccache"), str(programs / "kache")

        def chosen() -> list:
            self.assertEqual(self.step("build")[0], 0)
            return json.loads((self.base / "compiler").read_text())

        self.assertEqual(chosen(), ["", None])
        for name in (kache, sccache):
            Path(name).write_text("#!/bin/sh\n")
            Path(name).chmod(0o755)
            with (self.root / "baukit.toml").open("a") as settings:
                settings.write("[gate]\ncompiler-cache = true\n" if name == kache else "")
            self.assertEqual(chosen(), [name, "0"])
        self.environment["RUSTC_WRAPPER"] = ""
        self.assertEqual(chosen(), ["", None])

    def test_a_disk_without_room_for_the_build_is_no_empty_run(self) -> None:
        self.environment["FAKE_FREE_GB"] = "1"
        self.plan(planned("a"))
        for _ in range(2):
            status, output = self.step()
            self.assertEqual((status, self.calls()), (0, []), output)
            self.assertRegex(self.not_tested(), r"the disk has 1.0 GB free and the build needs \d+")

    def test_a_check_that_never_fits_fails_the_third_run(self) -> None:
        self.plan(planned("route"), unmutated_hangs=True)
        self.assertEqual([self.step()[0], self.step()[0]], [0, 0])
        status, output = self.step()
        self.assertEqual((status, self.mutated()), (1, ["route", "stopped"]), output)
        self.assertIn("`python3 scripts/mutants.py diff --budget 1800` once", output)
        self.assertIn("1 caught but not confirmed", self.not_tested())
        self.assertEqual(self.recorded(), "")
        self.plan(planned("route"))
        self.assertEqual(self.step()[0], 0)
        self.plan(planned("route", changed=True), unmutated_hangs=True)
        self.assertEqual(self.step()[0], 0)

    def test_an_interrupted_run_keeps_what_it_measured(self) -> None:
        self.plan(planned("a"), planned("fee", KERNEL, hangs=True))
        with self.start() as process:
            self.wait_for(lambda: self.calls().count("start") == 2)
            process.send_signal(signal.SIGTERM)
            process.communicate(timeout=60)
        self.assertEqual(process.returncode, mutants.INTERRUPTED_EXIT)
        self.assertEqual(self.timing()["mutants"], 1)
        self.plan(planned("a"), planned("fee", KERNEL))
        self.step()
        self.assertEqual(self.mutated(), ["fee"])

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
                self.assertEqual("deferred to nightly" in (self.not_tested() or ""), not tested)
                self.assertEqual(json.loads((state / "timing.json").read_text()), timing)

    def test_the_batches_of_a_run_share_one_server(self) -> None:
        self.plan(planned("route", changed=True), planned("fee", KERNEL))
        self.assertEqual(self.step()[0], 0)
        tests = f"tests with {SERVER_URL}"
        again = f"unmutated with {SERVER_URL}"
        self.assertEqual(self.server(), ["started", tests, again, tests, again, "removed"])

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
        self.assertIn("no mutant got a verdict", self.not_tested())

    def test_a_server_that_does_not_start_fails_the_run(self) -> None:
        (self.root / "scripts/quality-gate.sh").write_text("exit 1\n")
        self.plan(planned("a"))
        status, output = self.step()
        self.assertEqual((status, self.mutated()), (1, []), output)
        self.assertIn("the shared PostgreSQL server did not start", output)

    def test_a_stopped_or_killed_run_removes_the_server(self) -> None:
        self.plan(planned("slow", hangs=True))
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
        self.assertEqual(self.server(), ["tests with none", "unmutated with none"])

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
        self.plan(planned("a", changed=True), slow_baseline=True)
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
        reason = "the unmutated tests take 40 s, more than the first_run budget"
        self.assertEqual(self.not_tested(), f"{reason}; deferred to nightly")

    def test_each_test_run_removes_the_containers_and_networks_the_tests_of_the_tree_left(
        self,
    ) -> None:
        tree = self.shared / "tree/backend/crates/app-api"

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
        missed = planned("route", summary="MissedMutant", changed=True)
        self.plan(missed, cargo_tests=True)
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
                "cargo nextest run --no-run",
                "docker rm --force --volumes killed-earlier",
                "cargo nextest run",
                "docker rm --force --volumes stopped-test",
                "docker network rm test-net",
            ],
        )
        state = json.loads((self.base / "docker.json").read_text())
        self.assertEqual([c["Id"] for c in state["containers"]], ["other-checkout"])
        self.assertEqual([n["Id"] for n in state["networks"]], ["dev-net"])

    def test_each_test_run_drops_the_databases_left_on_the_server_of_the_run(self) -> None:
        def server(identity: str, port: int) -> dict:
            ports = f"127.0.0.1:{port}->5432/tcp"
            return {"Id": identity, "Labels": {}, "Networks": [], "Ports": ports}

        servers = [server("other-run", 55433), server("own", 55432), server("longer-port", 15543)]
        self.docker({"containers": servers, "networks": []})
        missed = planned("route", summary="MissedMutant", changed=True)
        self.plan(missed, cargo_tests=True)
        status, output = self.step()
        self.assertEqual(status, 0, output)
        clients = [
            " ".join(line.split()[:4]) if line.startswith("docker") else line
            for line in self.docker_calls()
            if line.startswith(("cargo", "docker exec"))
        ]
        drop = "docker exec --interactive own"
        self.assertEqual(clients, ["cargo nextest run --no-run", drop, "cargo nextest run", drop])
        for statement in (line for line in self.docker_calls() if line.startswith("sql")):
            self.assertIn("starts_with(datname, 'baukit_test_') AND NOT EXISTS", statement)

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
        tests = [
            f"tests with {SERVER_URL}",
            "fixture at http://fixture",
            f"unmutated with {SERVER_URL}",
        ]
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
        self.plan(planned("a"), builds_cut_short=1)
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
