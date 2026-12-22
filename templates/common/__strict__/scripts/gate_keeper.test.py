import fcntl
import importlib.util
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
import uuid
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().with_name("gate_keeper.py")
sys.path.insert(0, str(SCRIPT.parent))
spec = importlib.util.spec_from_file_location("gate_keeper", SCRIPT)
keeper = importlib.util.module_from_spec(spec)
sys.modules["gate_keeper"] = keeper
spec.loader.exec_module(keeper)
processes = sys.modules["gate_processes"]

SESSION = f"session-{uuid.uuid4()}"
SLEEP = "import time; time.sleep(600)"
AVD = "baukit-pool-0-abc"
SHORT_SECONDS = 0.2
# Each file in $CONTAINERS is a container and holds its label.
DOCKER = """#!/bin/sh
[ ! -e "$CONTAINERS/../no-daemon" ] || exit 1
command="$1"
case "$command" in
  ps) cd "$CONTAINERS" && grep -lx "${5#label=}" * 2>/dev/null; exit 0 ;;
  stop) [ ! -e "$CONTAINERS/../stubborn" ] || exit 1; shift 3 ;;
  rm) shift 2 ;;
esac
cd "$CONTAINERS" && rm "$@"
"""


class KeeperTestCase(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.pool = self.root / "pool"
        self.pool.mkdir()
        self.session = keeper.Session(SESSION, os.getpid(), self.pool, self.root / "sessions")

    def run_beside(self, *arguments, session="", code=SLEEP, **options):
        environment = {**os.environ, keeper.SESSION_ENV: session}
        process = subprocess.Popen(
            [sys.executable, "-c", code, *arguments], env=environment, **options
        )
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        return process

    def lease(self, avd=AVD, owner=None):
        path = self.pool / "slot-0.lease"
        path.write_text(f"owner_pid={owner or os.getpid()}\navd={avd}\n")
        return path


class SessionTests(KeeperTestCase):
    def pids(self):
        return {emulator.process.pid for emulator in self.session.emulators()}

    def test_only_emulators_with_the_session_in_their_environment_are_its_own(self):
        own = self.run_beside("-avd", "qa", session=SESSION)
        self.run_beside("-avd", "qa", session="another")
        self.run_beside("daemon", session=SESSION)
        self.await_pids({own.pid})

    def await_pids(self, expected):
        deadline = time.monotonic() + 10
        while self.pids() != expected and time.monotonic() < deadline:
            time.sleep(0.02)
        self.assertEqual(self.pids(), expected)

    def test_an_idle_pool_emulator_stays_and_a_leased_one_does_not(self):
        emulator = self.run_beside("-avd", AVD, session=SESSION)
        lease = self.lease()
        self.await_pids({emulator.pid})
        lease.unlink()
        self.assertEqual(self.session.left(), [])

    def test_the_lease_covers_an_emulator_of_an_earlier_session(self):
        emulator = self.run_beside("-avd", AVD, session="earlier")
        self.lease()
        (self.pool / "slot-0.pid").write_text(f"{emulator.pid}\n")
        self.await_pids({emulator.pid})

    def test_a_reused_pid_of_a_slot_is_no_emulator(self):
        self.lease()
        (self.pool / "slot-0.pid").write_text(f"{self.run_beside().pid}\n")
        self.assertEqual(self.pids(), set())

    def test_leases_of_another_owner_are_not_left_and_stay(self):
        lease = self.lease(owner=1)
        self.assertEqual(self.session.left(), [])
        self.session.end()
        self.assertTrue(lease.exists())

    def test_ending_kills_the_emulators_and_drops_their_leases(self):
        emulator = self.run_beside("-avd", AVD, session=SESSION)
        lease = self.lease()
        self.await_pids({emulator.pid})
        self.session.end()
        self.assertEqual(self.session.left(), [])
        self.assertIsNotNone(emulator.wait(5))
        self.assertFalse(lease.exists())

    def test_ending_kills_an_emulator_that_ignores_a_polite_signal(self):
        ignoring = "import signal; signal.signal(signal.SIGTERM, signal.SIG_IGN); print(flush=True)"
        emulator = self.run_beside(
            "-avd", "qa", session=SESSION, code=f"{ignoring}\n{SLEEP}", stdout=subprocess.PIPE
        )
        self.addCleanup(emulator.stdout.close)
        emulator.stdout.readline()
        with patch.object(keeper, "KILL_SECONDS", SHORT_SECONDS):
            self.session.end()
        self.assertEqual(emulator.wait(5), -signal.SIGKILL)

    def test_a_lease_stays_while_its_emulator_lives(self):
        emulator = self.run_beside("-avd", AVD, session=SESSION)
        lease = self.lease()
        self.await_pids({emulator.pid})
        with (
            patch.object(keeper, "KILL_SECONDS", SHORT_SECONDS),
            patch.object(processes.Process, "signal"),
        ):
            self.session.end()
        self.assertTrue(lease.exists())
        self.assertIn(f"emulator {AVD} (pid {emulator.pid})", self.session.left())
        self.assertEqual(self.session.manual_stop(), f"kill -KILL {emulator.pid}; rm {lease}")

    def test_a_pool_lock_that_stays_held_is_named_with_its_holder(self):
        lease = self.lease()
        path = self.pool / "pool.lock"
        with path.open("a") as lock:
            holder = self.run_beside(stdin=lock)
            fcntl.flock(lock, fcntl.LOCK_EX)
        with patch.object(keeper, "POOL_LOCK_SECONDS", SHORT_SECONDS):
            obstacle = self.session.end()
        self.assertRegex(obstacle, rf"^{path} is still locked .* by pid {holder.pid} \(")
        self.assertEqual(self.session.left(), [f"lease {lease}"])


class ContainerTests(KeeperTestCase):
    def setUp(self):
        super().setUp()
        self.containers = self.root / "containers"
        for directory in ("containers", "bin", "sessions"):
            (self.root / directory).mkdir()
        docker = self.root / "bin/docker"
        docker.write_text(DOCKER)
        docker.chmod(0o755)
        path = f"{docker.parent}:{os.environ['PATH']}"
        environment = patch.dict(os.environ, PATH=path, CONTAINERS=str(self.containers))
        environment.start()
        self.addCleanup(environment.stop)
        (self.root / "sessions" / SESSION).touch()

    def container(self, name, session=SESSION):
        path = self.containers / name
        path.write_text(f"{keeper.CONTAINER_LABEL}={session}\n")
        return path

    def test_only_containers_of_the_session_are_left_and_end(self):
        own, other = self.container("c1"), self.container("c2", "another")
        self.assertEqual(self.session.left(), ["emulator container c1"])
        self.assertEqual(self.session.manual_stop(), "docker rm --force c1")
        self.session.end()
        self.assertEqual(self.session.left(), [])
        self.assertFalse(own.exists())
        self.assertTrue(other.exists())

    def test_a_container_that_does_not_stop_is_removed(self):
        self.container("c1")
        (self.root / "stubborn").touch()
        self.session.end()
        self.assertEqual(self.session.left(), [])

    def test_a_docker_that_does_not_answer_counts_as_a_container_left(self):
        (self.root / "no-daemon").touch()
        self.assertRegex(self.session.left()[0], "docker does not answer")

    def test_a_session_without_containers_never_asks_docker(self):
        (self.root / "no-daemon").touch()
        (self.root / "sessions" / SESSION).unlink()
        self.assertEqual(self.session.left(), [])


class StopCommandTests(KeeperTestCase):
    def test_a_stop_command_that_hangs_ends_with_everything_it_started(self):
        child = self.root / "child"
        command = ["sh", "-c", f"(sleep 600 & echo $! >{child}); sleep 600"]
        with patch.object(keeper, "STOP_TIMEOUT_SECONDS", 1):
            stopped = keeper.run_stop(command, dict(os.environ), self.root / "log")
        self.assertFalse(stopped)
        self.assertFalse(processes.Process.of(int(child.read_text())).alive())


class StepGroupTests(KeeperTestCase):
    def test_a_group_whose_number_belongs_to_a_new_process_is_spared(self):
        foreign = self.run_beside(start_new_session=True)
        keeper.end_steps([processes.Process(foreign.pid, "earlier")], 1)
        self.assertIsNone(foreign.poll())

    def test_members_of_a_group_whose_leader_is_gone_end(self):
        leader = subprocess.Popen(
            ["sh", "-c", "sleep 600 & echo $!"], stdout=subprocess.PIPE, start_new_session=True
        )
        member = processes.Process.of(int(leader.stdout.readline()))
        step = processes.Process.of(leader.pid)
        leader.wait(10)
        leader.stdout.close()
        self.assertTrue(member.alive())
        keeper.end_steps([step], 5)
        self.assertFalse(member.alive())

    def test_only_steps_that_did_not_end_are_reported(self):
        read_end, write_end = os.pipe()
        os.write(write_end, b"start 11\nstart 12\nend 11\nstart 13\ndone\nstart 14\n")
        os.close(write_end)
        with os.fdopen(read_end, "rb") as inbox:
            self.assertEqual([step.pid for step in keeper.listen(inbox)], [12, 13])


class ProcessTests(KeeperTestCase):
    def test_a_signal_reaches_only_the_process_with_the_recorded_start(self):
        process = self.run_beside()
        processes.Process(process.pid, "earlier").signal(signal.SIGKILL)
        self.assertIsNone(process.poll())
        processes.Process.of(process.pid).signal(signal.SIGKILL)
        self.assertEqual(process.wait(5), -signal.SIGKILL)

    def test_a_zombie_is_not_alive(self):
        process = subprocess.Popen(["true"])
        self.addCleanup(process.wait)
        deadline = time.monotonic() + 10
        while processes.Process.of(process.pid).alive() and time.monotonic() < deadline:
            time.sleep(0.02)
        self.assertFalse(processes.Process.of(process.pid).alive())


if __name__ == "__main__":
    unittest.main()
