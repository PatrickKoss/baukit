import contextlib
import io
import os
import re
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from collections.abc import Callable
from pathlib import Path
from unittest import mock

import trace_e2e_suite as suite
from fork_stops import (
    ForkStop,
    build_library,
    end_session,
    needs_a_preloaded_library,
    preloaded,
)
from process_runner import children_of, start_process

SCRIPT = (Path(__file__).resolve().parent / "trace-e2e.sh").read_text()


class FakeTraceE2e:
    def __init__(self, statuses: dict[str, int]) -> None:
        self.statuses = statuses
        self.calls: list[tuple[list[str], dict[str, str]]] = []

    def __call__(self, command: list[str], log: Path, env: dict[str, str]) -> int:
        arguments = command[2:]
        self.calls.append((arguments, env))
        status = self.statuses.get(log.stem, 0)
        log.write_text(f"output\nresult={log.stem} ended with {status}\n")
        return status


class OverlappingLanes(FakeTraceE2e):
    """Every lane holds its port offset until all of them have one, as in a real run."""

    def __init__(self) -> None:
        super().__init__({})
        self.started = threading.Barrier(len(suite.LANES), timeout=30)

    def __call__(self, command: list[str], log: Path, env: dict[str, str]) -> int:
        if log.stem == "fixture":
            self.started.wait()
        return super().__call__(command, log, env)


class TraceE2eSuiteTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.counts = self.root / "counts"

    def run_suite(self, runner: FakeTraceE2e, *arguments: str) -> tuple[int, str]:
        output = io.StringIO()
        env = {
            "BAUKIT_GATE_COUNTS": str(self.counts),
            "BAUKIT_BIN": "/other/baukit",
            "TRACE_E2E_PROJECT": "one-for-all",
            "XDG_CACHE_HOME": str(self.root / "cache"),
        }
        for number in (signal.SIGINT, signal.SIGTERM):
            self.addCleanup(signal.signal, number, signal.getsignal(number))
        places = ["--work", str(self.root / "work"), "--out", str(self.root / "out")]
        with mock.patch.dict(os.environ, env), contextlib.redirect_stdout(output):
            code = suite.main([*places, *arguments], run=runner)
        return code, output.getvalue()

    def test_every_scenario_and_revert_runs_and_is_counted(self) -> None:
        runner = FakeTraceE2e({})
        code, output = self.run_suite(runner)
        self.assertEqual(code, 0, output)
        reverts = set(re.search(r'^REVERTS="([^"]+)"', SCRIPT, re.M)[1].split())
        scenarios = set(re.search(r'^SCENARIOS="([^"]+)"', SCRIPT, re.M)[1].split())
        runs = [arguments for arguments, _ in runner.calls if arguments[0] == "run"]
        self.assertEqual({revert for run in runs for revert in run[4:]}, reverts)
        # The generated-fixture gate runs fixture-gate in its platform flavors.
        self.assertEqual({run[3] for run in runs}, scenarios - {"fixture-gate"})
        self.assertIn(f"checked {len(reverts)} design reverts", self.counts.read_text())

    def test_lanes_use_their_own_ports_and_the_cli_of_the_checkout(self) -> None:
        runner = OverlappingLanes()
        self.run_suite(runner)
        offsets = {env["TRACE_E2E_PORT_OFFSET"] for _, env in runner.calls}
        self.assertEqual(len(offsets), len(suite.LANES))
        self.assertFalse([env for _, env in runner.calls if "BAUKIT_BIN" in env])
        self.assertFalse([env for _, env in runner.calls if "TRACE_E2E_PROJECT" in env])

    def test_a_second_suite_in_the_same_work_directory_stops_before_it_runs(self) -> None:
        runner = FakeTraceE2e({})
        with (
            suite.only_suite_in(self.root / "work", ["web"]),
            self.assertRaisesRegex(SystemExit, "another trace-e2e suite runs in .*/work"),
        ):
            self.run_suite(runner)
        self.assertEqual(runner.calls, [])
        self.assertEqual(self.run_suite(runner)[0], 0)

    def test_the_lanes_run_side_by_side_as_suites_of_their_own(self) -> None:
        """The gate runs one suite for each lane in the same directory. Their counts add up."""
        total: dict[str, int] = {}
        rejected = []
        for lane in suite.LANES:
            others = [other.name for other in suite.LANES if other != lane]
            self.counts.write_text("")
            runner = FakeTraceE2e({})
            with suite.only_suite_in(self.root / "work", others):
                code, output = self.run_suite(runner, "--lane", lane.name)
            self.assertEqual(code, 0, output)
            rejected += re.findall(r"^\S+ +(\S+) +rejected ", output, re.M)
            for line in self.counts.read_text().splitlines():
                _, number, what = line.split(" ", 2)
                total[what] = total.get(what, 0) + int(number)
        self.assertEqual(total, {"trace scenarios": 11, "design reverts": 6})
        reverts = re.search(r'^REVERTS="([^"]+)"', SCRIPT, re.M)[1].split()
        self.assertCountEqual(rejected, reverts)

    def test_a_port_offset_in_use_goes_to_no_second_lane(self) -> None:
        env = {"XDG_CACHE_HOME": str(self.root / "cache")}
        with suite.free_port_offset(env) as first, suite.free_port_offset(env) as second:
            self.assertNotEqual(first, second)
            with socket.socket() as listener:
                listener.bind(("127.0.0.1", 0))
                listener.listen()
                busy = listener.getsockname()[1]
                self.assertFalse(suite.is_free(busy))
        with suite.free_port_offset(env) as again:
            self.assertEqual(again, first)

    def test_the_offsets_never_give_two_lanes_the_same_port(self) -> None:
        ports = [port + offset for offset in suite.PORT_OFFSETS for port in suite.HOST_PORTS]
        self.assertEqual(len(ports), len(set(ports)))
        self.assertLess(max(ports), 32768)

    def test_a_failed_run_fails_the_step_and_shows_its_reason(self) -> None:
        code, output = self.run_suite(FakeTraceE2e({"f05-joblease-attempt": 5}))
        self.assertEqual(code, 1)
        self.assertRegex(output, r"f05 +joblease-attempt +rejected +5 .*ended with 5")

    def test_a_product_that_cannot_be_generated_fails_its_whole_lane(self) -> None:
        runner = FakeTraceE2e({"fixture": 2})
        code, output = self.run_suite(runner, "--lane", "web")
        self.assertEqual(code, 1)
        self.assertEqual(len(runner.calls), 1)
        self.assertRegex(output, r"delete-during-sync +erasure-lock-free-guard +rejected +2 ")


# Plays trace-e2e.sh: `fixture` ends at once, `run` waits in a child and cleans up at its end.
FAKE_SCRIPT = """#!/usr/bin/env bash
[ "$1" != run ] || trap 'echo "cleaned $4" >>"$FAKE_LOG"' EXIT
echo "start $1 ${4:-} $$" >>"$FAKE_LOG"
[ "$1" = run ] || exit 0
sleep 60
"""
RUN_FAKE = """
import sys
from pathlib import Path
import trace_e2e_suite as suite
suite.SCRIPT = Path(sys.argv.pop(1))
sys.exit(suite.main())
"""


class StoppedSuiteTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.log = self.root / "log"
        self.log.touch()
        (self.root / "script.sh").write_text(FAKE_SCRIPT)

    def lines(self, start: str) -> list[str]:
        return [line for line in self.log.read_text().splitlines() if line.startswith(start)]

    def wait_until(self, condition: Callable[[], bool]) -> None:
        deadline = time.monotonic() + 30
        while not condition():
            self.assertLess(time.monotonic(), deadline, self.log.read_text())
            time.sleep(0.05)

    def stopped_by(self, number: int, *, group: bool) -> tuple[int, str]:
        env = {**os.environ, "FAKE_LOG": str(self.log), "XDG_CACHE_HOME": str(self.root / "cache")}
        env.pop("BAUKIT_GATE_COUNTS", None)
        places = ["--work", str(self.root / "work"), "--out", str(self.root / "out")]
        command = [sys.executable, "-c", RUN_FAKE, str(self.root / "script.sh"), *places]
        with start_process(
            command,
            env=env,
            cwd=Path(__file__).resolve().parent,
            stdout=subprocess.PIPE,
            text=True,
            start_new_session=True,
        ) as process:
            self.wait_until(lambda: len(self.lines("start run")) == len(suite.LANES))
            if group:
                os.killpg(process.pid, number)
            else:
                process.send_signal(number)
            output, _ = process.communicate(timeout=60)
        return process.returncode, output

    def assert_every_run_ended(self) -> None:
        self.wait_until(lambda: len(self.lines("cleaned")) == len(suite.LANES))
        started = self.lines("start run")
        self.assertEqual(len(started), len(suite.LANES), started)
        pids = [line.split()[-1] for line in started]
        self.wait_until(lambda: not any(Path(f"/proc/{pid}").exists() for pid in pids))

    def test_a_signal_ends_the_running_scenarios_and_starts_no_other(self) -> None:
        for number, group in ((signal.SIGINT, True), (signal.SIGTERM, False)):
            with self.subTest(signal=number):
                self.log.write_text("")
                status, output = self.stopped_by(number, group=group)
                self.assertEqual(status, 128 + number, output)
                self.assertIn(f"stopped by {signal.Signals(number).name}", output)
                self.assert_every_run_ended()

    def test_a_killed_suite_takes_its_scenarios_with_it(self) -> None:
        self.stopped_by(signal.SIGKILL, group=False)
        self.assert_every_run_ended()

    def test_a_run_gets_one_stop_signal_for_every_thread_of_a_killed_suite(self) -> None:
        count = (
            'trap "echo stop >>$1" TERM; echo ready >>"$1"; for _ in {1..20}; do sleep 0.1; done'
        )
        with start_process(
            [*suite.RUN, "bash", "-c", count, "run", str(self.log)], start_new_session=True
        ) as process:
            self.wait_until(lambda: self.lines("ready"))
            for _ in range(4):
                process.send_signal(signal.SIGUSR1)
                time.sleep(0.15)
        self.assertEqual((process.returncode, self.lines("stop")), (0, ["stop"]))

    def forked_or_ended(self, run: subprocess.Popen) -> bool:
        """The stop at the fork can end the script before a busy host shows its child."""
        return bool(self.lines("cleaned") or children_of(children_of({run.pid})))

    @needs_a_preloaded_library
    def test_a_program_that_lost_the_stop_at_its_fork_ends_too(self) -> None:
        script = 'trap "echo cleaned >>$1" EXIT; sleep 60; :'
        library = build_library(self.root)
        for sender in ("child", "parent"):
            with self.subTest(sender=sender):
                self.log.write_text("")
                counter = self.root / f"forks-{sender}"
                bash = ["bash", "-c", script, "run", str(self.log)]
                stop = ForkStop(1, sender, only_the_script=True)
                command = preloaded(library, counter, stop, bash)
                with start_process([*suite.RUN, *command], start_new_session=True) as process:
                    try:
                        self.wait_until(lambda run=process: self.forked_or_ended(run))
                        process.send_signal(signal.SIGTERM)
                        status = process.wait(timeout=20)
                    finally:
                        end_session(process)
                self.assertEqual((status, self.lines("cleaned")), (143, ["cleaned"]))


if __name__ == "__main__":
    unittest.main()
