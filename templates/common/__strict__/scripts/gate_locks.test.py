import contextlib
import fcntl
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import textwrap
import threading
import time
import unittest
import unittest.mock
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))


def load(name):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


locks = load("gate_locks")
gate = load("gate")


def wait_until(condition, seconds):
    deadline = time.monotonic() + seconds
    while not condition():
        if time.monotonic() >= deadline:
            raise AssertionError(f"nothing happened within {seconds} s")
        time.sleep(0.01)


def finish(thread, seconds):
    # Thread.join(timeout) uses the wall clock on Pythons without sem_clockwait, and WSL steps it forward.
    deadline = time.monotonic() + seconds
    while thread.is_alive() and time.monotonic() < deadline:
        time.sleep(0.01)


POOL_WORKER = textwrap.dedent("""
    import sys, time
    sys.path.insert(0, sys.argv[1])
    import gate_locks
    from pathlib import Path
    pool = gate_locks.CorePool(Path(sys.argv[2]), int(sys.argv[3]))
    events = sys.argv[4]
    def log(sign, cores):
        with open(events, "a") as out:
            out.write(f"{sign}{cores}\\n")
    for _ in range(6):
        cores = pool.acquire(2, 1)
        log("+", cores)
        time.sleep(0.05)
        log("-", cores)
        pool.release(cores)
""")


MODE_WORKER = textwrap.dedent("""
    import sys, time
    sys.path.insert(0, sys.argv[1])
    import gate_locks
    from pathlib import Path
    holder = gate_locks.ResourceLocks(Path(sys.argv[2]))
    mode = gate_locks.Mode[sys.argv[3]]
    events = sys.argv[4]
    def log(sign):
        with open(events, "a") as out:
            out.write(f"{sign}{mode.name}\\n")
    for _ in range(8):
        with holder.hold([gate_locks.Need("docker-network", mode)]):
            log("+")
            time.sleep(0.03)
            log("-")
""")

HOLD_AND_WAIT = (
    "import sys, time; sys.path.insert(0, sys.argv[1]); import gate_locks;"
    "from pathlib import Path;"
    "hold = gate_locks.ResourceLocks(Path(sys.argv[2])).hold("
    "[gate_locks.Need('docker-network', gate_locks.Mode.CREATOR)]);"
    "hold.__enter__(); print('held', flush=True); time.sleep(60)"
)


def excl(*names):
    return [locks.Need(name) for name in names]


def shared(name):
    return locks.Need(name, locks.Mode.SHARED)


def creator(name):
    return locks.Need(name, locks.Mode.CREATOR)


def is_locked(path):
    descriptor = os.open(path, os.O_RDWR | os.O_CREAT)
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        return True
    finally:
        os.close(descriptor)
    return False


class ResourceTests(unittest.TestCase):
    def test_defaults_name_the_emulator_and_the_compose_network(self):
        resources = locks.resource_map({})
        self.assertEqual(
            locks.resources_for({"android-e2e", "mobile"}, resources),
            [locks.Need("android"), creator("docker-network")],
        )
        self.assertEqual(
            locks.resources_for({"full-stack-e2e", "stack"}, resources), excl("docker-network")
        )
        self.assertEqual(locks.resources_for({"playwright", "web"}, resources), [])
        self.assertEqual(locks.resources_for({"web-unit", "web"}, resources), [])

    def test_settings_extend_the_resources(self):
        settings = {
            "quality": {
                "resources": {"android": ["my-emulator"], "docker-network": ["compose"]},
                "shared_resources": {"docker-network": ["host-browser"], "gpu": ["host-browser"]},
            }
        }
        resources = locks.resource_map(settings)
        self.assertEqual(locks.resources_for({"my-emulator"}, resources), excl("android"))
        self.assertEqual(locks.resources_for({"x", "compose"}, resources), excl("docker-network"))
        self.assertEqual(
            locks.resources_for({"host-browser"}, resources),
            [shared("docker-network"), shared("gpu")],
        )
        self.assertEqual(
            locks.resources_for({"host-browser", "compose"}, resources),
            [locks.Need("docker-network"), shared("gpu")],
        )

    def test_a_step_in_more_than_one_mode_locks_exclusively(self):
        settings = {
            "quality": {
                "resources": {"docker-network": ["compose"]},
                "shared_resources": {"docker-network": ["host-browser"]},
                "creator_resources": {"docker-network": ["networks"], "gpu": ["networks"]},
            }
        }
        resources = locks.resource_map(settings)
        self.assertEqual(
            locks.resources_for({"networks"}, resources),
            [creator("docker-network"), creator("gpu")],
        )
        for names in ({"networks", "host-browser"}, {"networks", "compose"}):
            with self.subTest(names=names):
                self.assertEqual(
                    locks.resources_for(names, resources),
                    [locks.Need("docker-network"), creator("gpu")],
                )
        self.assertEqual(
            locks.resources_for({"mobile", "android-e2e"}, locks.resource_map({})),
            [locks.Need("android"), creator("docker-network")],
        )
        moved = locks.resource_map({"quality": {"resources": {"docker-network": ["android-e2e"]}}})
        self.assertEqual(
            locks.resources_for({"android-e2e"}, moved), excl("android", "docker-network")
        )

    def test_tokens_round_trip_and_old_tokens_parse(self):
        for need in (locks.Need("docker-network"), shared("docker-network"), creator("gpu")):
            self.assertEqual(locks.Need.parse(need.token), need)
        self.assertEqual(locks.Need.parse("android"), locks.Need("android"))
        self.assertEqual(locks.Need.parse("docker-network~shared"), shared("docker-network"))
        self.assertEqual(creator("docker-network").token, "docker-network~creator")

    def test_conflicts_follow_the_modes(self):
        modes = [locks.Need("net"), shared("net"), creator("net")]
        compatible = {(shared("net"), shared("net")), (creator("net"), creator("net"))}
        for mine in modes:
            for theirs in modes:
                with self.subTest(mine=mine, theirs=theirs):
                    self.assertEqual(mine.conflicts_with(theirs), (mine, theirs) not in compatible)
                    self.assertFalse(mine.conflicts_with(locks.Need("other", theirs.mode)))

    def test_unknown_members_are_reported(self):
        settings = {
            "quality": {
                "resources": {"android": ["nope", "web"]},
                "shared_resources": {"gpu": ["gone"]},
                "creator_resources": {"docker-network": ["missing"]},
            }
        }
        self.assertEqual(
            locks.unknown_resource_members(settings, {"web"}), ["gone", "missing", "nope"]
        )

    def test_locks_are_held_only_while_the_step_runs_in_order(self):
        with tempfile.TemporaryDirectory() as directory:
            holder = locks.ResourceLocks(Path(directory))
            android, browser = Path(directory) / "android.lock", Path(directory) / "browser.lock"
            holder.directory.mkdir(exist_ok=True)
            with holder.hold(excl("android", "browser")) as waits:
                self.assertEqual([wait.resource for wait in waits], ["android", "browser"])
                self.assertTrue(is_locked(android))
                self.assertTrue(is_locked(browser))
            self.assertFalse(is_locked(android))
            self.assertFalse(is_locked(browser))

    def test_a_second_holder_waits_for_the_first(self):
        with tempfile.TemporaryDirectory() as directory:
            holder = locks.ResourceLocks(Path(directory))
            order = []
            with holder.hold(excl("android")):

                def contend():
                    with holder.hold(excl("android")):
                        order.append("got")

                waiter = threading.Thread(target=contend)
                waiter.start()
                finish(waiter, 0.2)
                self.assertEqual(order, [])
            finish(waiter, 2)
            self.assertEqual(order, ["got"])

    def test_a_two_lock_step_is_not_overtaken_by_later_single_lock_steps(self):
        with tempfile.TemporaryDirectory() as directory:
            holder = locks.ResourceLocks(Path(directory))
            order = []

            def take(resources, label, seconds):
                with holder.hold(resources):
                    order.append(label)
                    time.sleep(seconds)

            with holder.hold(excl("browser")):
                both = threading.Thread(
                    target=take, args=(excl("android", "browser"), "both", 0.05)
                )
                both.start()
                while len(list(holder.queue.glob("*.ticket"))) < 1:
                    time.sleep(0.01)
                singles = [
                    threading.Thread(target=take, args=(excl("browser"), f"single{n}", 0.05))
                    for n in range(6)
                ]
                for single in singles:
                    single.start()
                    time.sleep(0.02)
            for thread in [both, *singles]:
                finish(thread, 30)
            self.assertEqual(order[0], "both")
            self.assertEqual(len(order), 7)

    def test_a_two_lock_step_gets_its_locks_while_single_lock_steps_keep_arriving(self):
        with tempfile.TemporaryDirectory() as directory:
            holder = locks.ResourceLocks(Path(directory))
            stop = threading.Event()
            workers = []

            def stream():
                while not stop.is_set():
                    with holder.hold(excl("browser")):
                        time.sleep(0.03)

            for _ in range(3):
                worker = threading.Thread(target=stream)
                worker.start()
                workers.append(worker)
            time.sleep(0.2)
            started = time.monotonic()
            with holder.hold(excl("android", "browser")):
                waited = time.monotonic() - started
            stop.set()
            for worker in workers:
                finish(worker, 10)
            self.assertLess(waited, 2)

    def test_a_dead_waiter_does_not_block_later_steps(self):
        with tempfile.TemporaryDirectory() as directory:
            holder = locks.ResourceLocks(Path(directory))
            code = (
                "import sys; sys.path.insert(0, sys.argv[1]); import gate_locks;"
                "from pathlib import Path;"
                "gate_locks.ResourceLocks(Path(sys.argv[2])).enqueue("
                "[gate_locks.Need('android'), gate_locks.Need('browser')])"
            )
            subprocess.run([sys.executable, "-c", code, str(SCRIPTS), directory], check=True)
            self.assertEqual(len(list(holder.queue.glob("*.ticket"))), 1)
            with holder.hold(excl("browser")):
                pass
            self.assertEqual(list(holder.queue.glob("*.ticket")), [])

    def test_disjoint_resources_do_not_wait_for_each_other(self):
        with tempfile.TemporaryDirectory() as directory:
            holder = locks.ResourceLocks(Path(directory))
            with holder.hold(excl("android")):
                started = time.monotonic()
                with holder.hold(excl("docker-network")):
                    pass
                self.assertLess(time.monotonic() - started, 1)

    def test_shared_holders_run_together_and_exclude_an_exclusive_holder(self):
        with tempfile.TemporaryDirectory() as directory:
            holder = locks.ResourceLocks(Path(directory))
            with holder.hold([shared("docker-network")]):
                started = time.monotonic()
                with holder.hold([shared("docker-network")]):
                    self.assertLess(time.monotonic() - started, 1)
                got = []

                def exclusive():
                    with holder.hold(excl("docker-network")):
                        got.append(1)

                waiter = threading.Thread(target=exclusive)
                waiter.start()
                finish(waiter, 0.3)
                self.assertEqual(got, [])
            finish(waiter, 10)
            self.assertEqual(got, [1])

    def test_an_exclusive_waiter_gets_through_continuous_shared_arrivals(self):
        with tempfile.TemporaryDirectory() as directory:
            holder = locks.ResourceLocks(Path(directory))
            stop = threading.Event()
            workers = []

            def stream():
                while not stop.is_set():
                    with holder.hold([shared("docker-network")]):
                        time.sleep(0.03)

            for _ in range(4):
                worker = threading.Thread(target=stream)
                worker.start()
                workers.append(worker)
            time.sleep(0.2)
            started = time.monotonic()
            with holder.hold(excl("docker-network")):
                waited = time.monotonic() - started
                self.assertTrue(is_locked(Path(directory) / "docker-network.lock"))
            stop.set()
            for worker in workers:
                finish(worker, 10)
            self.assertLess(waited, 2)

    def test_shared_steps_queued_behind_an_exclusive_waiter_wait_for_it(self):
        with tempfile.TemporaryDirectory() as directory:
            holder = locks.ResourceLocks(Path(directory))
            order = []

            def take(need, label):
                with holder.hold([need]):
                    order.append(label)
                    time.sleep(0.05)

            with holder.hold([shared("docker-network")]):
                exclusive = threading.Thread(
                    target=take, args=(locks.Need("docker-network"), "exclusive")
                )
                exclusive.start()
                while not list(holder.queue.glob("*.ticket")):
                    time.sleep(0.01)
                later = threading.Thread(target=take, args=(shared("docker-network"), "later"))
                later.start()
                finish(later, 0.3)
                self.assertEqual(order, [])
            finish(exclusive, 10)
            finish(later, 10)
            self.assertEqual(order, ["exclusive", "later"])

    def test_creators_run_together(self):
        with tempfile.TemporaryDirectory() as directory:
            holder = locks.ResourceLocks(Path(directory))
            with holder.hold([creator("docker-network")]):
                started = time.monotonic()
                with holder.hold([creator("docker-network")]):
                    self.assertLess(time.monotonic() - started, 1)

    def assert_excludes(self, first, second):
        with tempfile.TemporaryDirectory() as directory:
            holder = locks.ResourceLocks(Path(directory))
            got = []

            def wait():
                with holder.hold([second]):
                    got.append(1)

            with holder.hold([first]):
                waiter = threading.Thread(target=wait)
                waiter.start()
                finish(waiter, 0.3)
                self.assertEqual(got, [])
            finish(waiter, 10)
            self.assertEqual(got, [1])

    def test_creators_and_shared_holders_exclude_each_other(self):
        for first, second in [
            (creator("docker-network"), shared("docker-network")),
            (shared("docker-network"), creator("docker-network")),
        ]:
            with self.subTest(first=first, second=second):
                self.assert_excludes(first, second)

    def test_creators_and_exclusive_holders_exclude_each_other(self):
        for first, second in [
            (creator("docker-network"), locks.Need("docker-network")),
            (locks.Need("docker-network"), creator("docker-network")),
        ]:
            with self.subTest(first=first, second=second):
                self.assert_excludes(first, second)

    def test_an_old_pin_exclusive_holder_excludes_creators_and_shared_holders(self):
        for need in (creator("docker-network"), shared("docker-network")):
            with self.subTest(need=need), tempfile.TemporaryDirectory() as directory:
                holder = locks.ResourceLocks(Path(directory))
                old = locks.open_locked(Path(directory) / "docker-network.lock")
                fcntl.flock(old, fcntl.LOCK_EX)
                got = []

                def wait(need=need, holder=holder, got=got):
                    with holder.hold([need]):
                        got.append(1)

                waiter = threading.Thread(target=wait)
                waiter.start()
                finish(waiter, 0.3)
                self.assertEqual(got, [])
                os.close(old)
                finish(waiter, 10)
                self.assertEqual(got, [1])

    def test_a_waiter_gets_through_continuous_arrivals_of_the_other_mode(self):
        for stream_need, waiter_need in [
            (creator("docker-network"), shared("docker-network")),
            (shared("docker-network"), creator("docker-network")),
        ]:
            with self.subTest(waiter=waiter_need), tempfile.TemporaryDirectory() as directory:
                holder = locks.ResourceLocks(Path(directory))
                stop = threading.Event()
                got = []

                def stream(need=stream_need, holder=holder, stop=stop):
                    while not stop.is_set():
                        with holder.hold([need]):
                            time.sleep(0.03)

                def wait(need=waiter_need, holder=holder, got=got):
                    with holder.hold([need]):
                        got.append(1)

                workers = [threading.Thread(target=stream) for _ in range(4)]
                for worker in workers:
                    worker.start()
                time.sleep(0.2)
                waiter = threading.Thread(target=wait)
                waiter.start()
                finish(waiter, 2)
                within_deadline = list(got)
                stop.set()
                for thread in [*workers, waiter]:
                    finish(thread, 10)
                self.assertEqual(within_deadline, [1])

    def test_each_mode_takes_its_own_file_before_it_probes_the_other(self):
        directory = Path("/locks")
        for need, own, other in [
            (shared("net"), "net.shared.lock", "net.creator.lock"),
            (creator("net"), "net.creator.lock", "net.shared.lock"),
        ]:
            with self.subTest(need=need):
                self.assertEqual(
                    locks.file_locks(directory, need),
                    [
                        locks.FileLock(directory / "net.lock", fcntl.LOCK_SH),
                        locks.FileLock(directory / own, fcntl.LOCK_SH),
                        locks.FileLock(directory / other, fcntl.LOCK_EX, probe=True),
                    ],
                )
        self.assertEqual(
            locks.file_locks(directory, locks.Need("net")),
            [locks.FileLock(directory / "net.lock", fcntl.LOCK_EX)],
        )

    def test_a_dead_creator_frees_the_resource(self):
        with tempfile.TemporaryDirectory() as directory:
            child = subprocess.Popen(
                [sys.executable, "-c", HOLD_AND_WAIT, str(SCRIPTS), directory],
                stdout=subprocess.PIPE,
                text=True,
            )
            self.addCleanup(child.stdout.close)
            self.addCleanup(child.wait, 10)
            self.addCleanup(child.kill)
            self.assertEqual(child.stdout.readline().strip(), "held")
            holder = locks.ResourceLocks(Path(directory))
            got = []

            def wait():
                with holder.hold([shared("docker-network")]):
                    got.append(1)

            waiter = threading.Thread(target=wait)
            waiter.start()
            finish(waiter, 0.3)
            self.assertEqual(got, [])
            child.kill()
            finish(waiter, 10)
            self.assertEqual(got, [1])

    def test_creators_and_shared_holders_never_overlap_across_processes(self):
        with tempfile.TemporaryDirectory() as directory:
            events = Path(directory) / "events"
            workers = [
                subprocess.Popen(
                    [
                        sys.executable,
                        "-c",
                        MODE_WORKER,
                        str(SCRIPTS),
                        str(Path(directory) / "locks"),
                        mode,
                        str(events),
                    ]
                )
                for mode in ("CREATOR", "SHARED", "CREATOR", "SHARED")
            ]
            for worker in workers:
                self.assertEqual(worker.wait(60), 0)
            running = {"CREATOR": 0, "SHARED": 0}
            for line in events.read_text().split():
                running[line[1:]] += 1 if line[0] == "+" else -1
                self.assertFalse(running["CREATOR"] and running["SHARED"], line)
            self.assertEqual(running, {"CREATOR": 0, "SHARED": 0})

    def test_wait_text_names_each_lock(self):
        text = locks.describe_waits([locks.LockWait("android", 3), locks.LockWait("browser", 0)])
        self.assertEqual(text, "waited 3 s for android.lock, waited 0 s for browser.lock")


class CorePoolTests(unittest.TestCase):
    def test_slots_are_taken_and_released(self):
        with tempfile.TemporaryDirectory() as directory:
            pool = locks.CorePool(Path(directory), 3)
            self.assertEqual(pool.acquire(2, 1), 2)
            self.assertEqual(pool.available(), 1)
            self.assertEqual(pool.acquire(5, 1), 1)
            self.assertEqual(pool.available(), 0)
            pool.release(2)
            self.assertEqual(pool.available(), 2)
            pool.release(1)
            self.assertEqual(pool.available(), 3)

    def test_a_gate_with_fewer_cores_takes_any_free_slots(self):
        with tempfile.TemporaryDirectory() as directory, contextlib.ExitStack() as held:
            large = locks.CorePool(Path(directory), 8)
            for number in range(4):
                slot = held.enter_context(large.slot(number).open("w"))
                fcntl.flock(slot, fcntl.LOCK_EX)
            small = locks.CorePool(Path(directory), 4)
            self.assertEqual(small.available(), 4)
            self.assertEqual(small.acquire(4, 4), 4)
            self.assertEqual(large.available(), 0)

    def test_a_gate_never_holds_more_than_its_own_cores(self):
        with tempfile.TemporaryDirectory() as directory:
            large = locks.CorePool(Path(directory), 8)
            small = locks.CorePool(Path(directory), 3)
            self.assertEqual(small.acquire(2, 1), 2)
            self.assertEqual(small.available(), 1)
            self.assertEqual(small.acquire(8, 1), 1)
            self.assertEqual(small.available(), 0)
            self.assertEqual(large.available(), 5)

    def test_a_gate_leaves_the_lowest_slots_to_gates_that_use_only_those(self):
        with tempfile.TemporaryDirectory() as directory, contextlib.ExitStack() as opened:
            locks.CorePool(Path(directory), 8)
            pool = locks.CorePool(Path(directory), 4)
            self.assertEqual(pool.acquire(4, 4), 4)
            for number in range(4):
                slot = opened.enter_context(pool.slot(number).open("w"))
                fcntl.flock(slot, fcntl.LOCK_EX | fcntl.LOCK_NB)

    def test_a_gate_with_fewer_cores_gets_its_share_of_the_whole_pool(self):
        with tempfile.TemporaryDirectory() as directory:
            pools = [locks.CorePool(Path(directory), size) for size in (12, 4)]
            large, small = (
                gate.CoreBudget(pool.size, None, 1024, gate.EmulatorReserve(1), pool)
                for pool in pools
            )
            self.assertEqual((large.share(1), small.share(1)), (6, 4))

    def test_a_step_waits_for_its_minimum(self):
        with tempfile.TemporaryDirectory() as directory:
            pool = locks.CorePool(Path(directory), 4)
            self.assertEqual(pool.acquire(3, 3), 3)
            granted = []
            waiter = threading.Thread(target=lambda: granted.append(pool.acquire(4, 2)))
            waiter.start()
            finish(waiter, 0.4)
            self.assertEqual(granted, [])
            pool.release(3)
            finish(waiter, 3)
            self.assertEqual(len(granted), 1)
            self.assertGreaterEqual(granted[0], 2)

    def test_a_waiter_may_start_with_part_of_a_release(self):
        with tempfile.TemporaryDirectory() as directory:
            pool = locks.CorePool(Path(directory), 4)
            self.assertEqual(pool.acquire(3, 3), 3)
            granted = []
            waiter = threading.Thread(target=lambda: granted.append(pool.acquire(4, 2)))
            waiter.start()
            time.sleep(0.2)

            close = locks.CorePool.close

            def release_one_then_the_rest(descriptors):
                if len(descriptors) != 3:
                    close(descriptors)
                    return
                os.close(descriptors[0])
                deadline = time.monotonic() + 3
                while not granted and time.monotonic() < deadline:
                    time.sleep(0.01)
                close(descriptors[1:])

            with unittest.mock.patch.object(
                locks.CorePool, "close", staticmethod(release_one_then_the_rest)
            ):
                pool.release(3)
            finish(waiter, 3)
            self.assertEqual(granted, [2])

    def test_core_budget_draws_from_the_pool(self):
        with tempfile.TemporaryDirectory() as directory:
            budget = gate.CoreBudget(
                4, None, 1024, gate.EmulatorReserve(2), locks.CorePool(Path(directory), 4)
            )
            other = locks.CorePool(Path(directory), 4)
            self.assertEqual(budget.acquire(3), 3)
            self.assertEqual(other.available(), 1)
            self.assertEqual(budget.available(), 1)
            budget.release(3)
            self.assertEqual(other.available(), 4)

    def test_concurrent_processes_never_exceed_the_pool(self):
        size = 4
        with tempfile.TemporaryDirectory() as directory:
            events = Path(directory) / "events"
            pool_directory = Path(directory) / "pool"
            workers = [
                subprocess.Popen(
                    [
                        sys.executable,
                        "-c",
                        POOL_WORKER,
                        str(SCRIPTS),
                        str(pool_directory),
                        str(size),
                        str(events),
                    ]
                )
                for _ in range(3)
            ]
            for worker in workers:
                self.assertEqual(worker.wait(60), 0)
            running = peak = 0
            for line in events.read_text().split():
                running += int(line)
                peak = max(peak, running)
            self.assertEqual(running, 0)
            self.assertGreater(peak, 2)
            self.assertLessEqual(peak, size)

    def test_gates_in_one_pool_split_the_cores(self):
        with tempfile.TemporaryDirectory() as directory:
            first = gate.CoreBudget(
                12, None, 1024, gate.EmulatorReserve(2), locks.CorePool(Path(directory), 12)
            )
            self.assertEqual(first.share(1), 12)
            second = gate.CoreBudget(
                12, None, 1024, gate.EmulatorReserve(2), locks.CorePool(Path(directory), 12)
            )
            self.assertEqual(first.share(1), 6)
            self.assertEqual(second.share(2), 3)
            code = (
                "import sys; sys.path.insert(0, sys.argv[1]); import gate_locks;"
                "from pathlib import Path;"
                "gate_locks.CorePool(Path(sys.argv[2]), 12)"
            )
            subprocess.run([sys.executable, "-c", code, str(SCRIPTS), directory], check=True)
            self.assertEqual(first.share(1), 6)

    def test_a_dead_process_frees_its_slots(self):
        with tempfile.TemporaryDirectory() as directory:
            code = (
                "import sys; sys.path.insert(0, sys.argv[1]); import gate_locks;"
                "from pathlib import Path;"
                "gate_locks.CorePool(Path(sys.argv[2]), 2).acquire(2, 2)"
            )
            subprocess.run([sys.executable, "-c", code, str(SCRIPTS), directory], check=True)
            self.assertEqual(locks.CorePool(Path(directory), 2).available(), 2)

    def test_children_inherit_no_lock_or_slot_descriptors(self):
        listing = (
            "import os;"
            "print('\\n'.join(os.readlink(f'/proc/self/fd/{n}') for n in os.listdir('/proc/self/fd') "
            "if os.path.exists(f'/proc/self/fd/{n}')))"
        )
        with tempfile.TemporaryDirectory() as directory:
            holder = locks.ResourceLocks(Path(directory) / "locks")
            pool = locks.CorePool(Path(directory) / "pool", 2)
            pool.acquire(2, 2)
            with holder.hold(excl("android", "browser")):
                child = subprocess.run(
                    [sys.executable, "-c", listing], capture_output=True, text=True, check=True
                )
            self.assertNotIn(directory, child.stdout)


LEASE_WORKER = textwrap.dedent("""
    import sys, time
    sys.path.insert(0, sys.argv[1])
    import gate_locks
    from pathlib import Path
    leases = gate_locks.SlotLeases(Path(sys.argv[2]))
    rule = gate_locks.CountedRule("docker-heavy", frozenset(), int(sys.argv[3]))
    events = sys.argv[4]
    for _ in range(4):
        with leases.hold([rule]):
            with open(events, "a") as out:
                out.write("+1\\n")
            time.sleep(0.05)
            with open(events, "a") as out:
                out.write("-1\\n")
""")

CRASHED_HOLDER = textwrap.dedent("""
    import os, sys
    sys.path.insert(0, sys.argv[1])
    import gate_locks
    from pathlib import Path
    leases = gate_locks.SlotLeases(Path(sys.argv[2]))
    rule = gate_locks.CountedRule("emulator-browser", frozenset(), 1)
    with leases.hold([rule]):
        os.kill(os.getpid(), 9)
""")


def rule(name="docker-heavy", capacity=2, members=()):
    return locks.CountedRule(name, frozenset(members), capacity)


class CountedResourceTests(unittest.TestCase):
    def test_defaults_map_browser_emulator_and_docker_steps(self):
        rules = locks.counted_map({}, {})
        self.assertEqual(
            [item.name for item in locks.counted_for({"playwright", "web"}, rules)],
            ["emulator-browser"],
        )
        for step in ("android-boot", "android-e2e", "webkit-repeats"):
            self.assertEqual(
                [item.name for item in locks.counted_for({step}, rules)], ["emulator-browser"]
            )
        for step in ("rust-tests", "full-stack-e2e"):
            self.assertEqual(
                [item.name for item in locks.counted_for({step}, rules)], ["docker-heavy"]
            )
        self.assertEqual(locks.counted_for({"web-unit", "web"}, rules), [])
        self.assertEqual({item.capacity for item in rules}, {2})

    def test_quality_resources_extend_the_counted_mapping(self):
        settings = {"quality": {"resources": {"docker-heavy": ["platform-e2e"], "gpu": ["x"]}}}
        rules = locks.counted_map(settings, {})
        self.assertEqual(
            [item.name for item in locks.counted_for({"platform-e2e"}, rules)], ["docker-heavy"]
        )
        self.assertEqual(locks.counted_for({"x"}, rules), [])
        exclusive = locks.resource_map(settings)
        self.assertEqual(locks.resources_for({"platform-e2e"}, exclusive), [])
        self.assertEqual(locks.resources_for({"x"}, exclusive), excl("gpu"))

    def test_capacity_comes_from_the_environment(self):
        rules = locks.counted_map({}, {locks.CAPACITY_ENV: "docker-heavy=1, emulator-browser=3"})
        self.assertEqual(
            {item.name: item.capacity for item in rules}, {"docker-heavy": 1, "emulator-browser": 3}
        )
        for text in ("docker-heavy=0", "gpu=1", "docker-heavy"):
            with self.subTest(text=text), self.assertRaises(ValueError):
                locks.counted_map({}, {locks.CAPACITY_ENV: text})

    def test_held_slots_name_their_resource(self):
        held = locks.held_resources(
            "/slots/docker-heavy.slot-1.lock,emulator-browser /slots/slot-2"
        )
        self.assertEqual(held, frozenset({"docker-heavy", "emulator-browser", "slot-2"}))

    def test_capacity_holds_across_processes(self):
        capacity = 2
        with tempfile.TemporaryDirectory() as directory:
            events = Path(directory) / "events"
            workers = [
                subprocess.Popen(
                    [
                        sys.executable,
                        "-c",
                        LEASE_WORKER,
                        str(SCRIPTS),
                        str(Path(directory) / "slots"),
                        str(capacity),
                        str(events),
                    ]
                )
                for _ in range(4)
            ]
            for worker in workers:
                self.assertEqual(worker.wait(60), 0)
            running = peak = 0
            for line in events.read_text().split():
                running += int(line)
                peak = max(peak, running)
                self.assertLessEqual(running, capacity)
            self.assertEqual(running, 0)
            self.assertEqual(peak, capacity)
            self.assertEqual(
                sorted(path.name for path in (Path(directory) / "slots").iterdir()),
                ["docker-heavy.slot-1.lock", "docker-heavy.slot-2.lock"],
            )

    def test_a_crashed_holder_frees_its_slot(self):
        with tempfile.TemporaryDirectory() as directory:
            crashed = subprocess.run(
                [sys.executable, "-c", CRASHED_HOLDER, str(SCRIPTS), directory], check=False
            )
            self.assertEqual(crashed.returncode, -9)
            leases = locks.SlotLeases(Path(directory))
            self.assertEqual(leases.free(rule("emulator-browser", 1)), 1)
            with leases.hold([rule("emulator-browser", 1)]) as taken:
                self.assertEqual(taken[0].slot.name, "emulator-browser.slot-1.lock")

    def test_a_full_resource_blocks_until_a_slot_frees(self):
        with tempfile.TemporaryDirectory() as directory:
            leases = locks.SlotLeases(Path(directory))
            outcome = []
            asking = threading.Event()

            def ask():
                asking.set()
                outcome.extend(self.lease_once(leases))

            with leases.hold([rule(capacity=1)]):
                waiter = threading.Thread(target=ask, daemon=True)
                waiter.start()
                wait_until(asking.is_set, 60)
                time.sleep(1.5)
                self.assertTrue(waiter.is_alive())
            finish(waiter, 10)
            self.assertFalse(waiter.is_alive())
            self.assertEqual(outcome[0].resource, "docker-heavy")
            self.assertGreaterEqual(outcome[0].seconds, 1)

    @staticmethod
    def lease_once(leases):
        with leases.hold([rule(capacity=1)]) as taken:
            return taken

    def test_a_shared_slot_stays_until_its_last_step_ends(self):
        rule = locks.CountedRule("docker-heavy", frozenset({"one", "two"}), 1, group="scenarios")
        with tempfile.TemporaryDirectory() as directory:
            leases = locks.SlotLeases(Path(directory))
            first, second, third = (leases.hold([rule]) for _ in range(3))
            (one,) = first.__enter__()
            (two,) = second.__enter__()
            self.assertEqual(one.slot, two.slot)
            first.__exit__(None, None, None)
            self.assertEqual(leases.free(rule), 0)
            (three,) = third.__enter__()
            self.assertEqual(three.slot, one.slot)
            second.__exit__(None, None, None)
            self.assertEqual(leases.free(rule), 0)
            third.__exit__(None, None, None)
            self.assertEqual(leases.free(rule), 1)

    def test_a_slot_the_caller_holds_is_not_leased_again(self):
        with tempfile.TemporaryDirectory() as directory:
            outer = locks.SlotLeases(Path(directory))
            with outer.hold([rule(capacity=1)]) as taken:
                environment = locks.held_environment({}, taken)
                inner = locks.SlotLeases.from_environment(
                    {locks.HEAVY_SLOT_DIR_ENV: directory, **environment}
                )
                with inner.hold([rule(capacity=1)]) as again:
                    self.assertIsNone(again[0].slot)
                self.assertEqual(
                    environment[locks.HEAVY_SLOT_HELD_ENV],
                    str(Path(directory) / "docker-heavy.slot-1.lock"),
                )

    def test_without_a_slot_dir_there_are_no_leases(self):
        self.assertIsNone(locks.SlotLeases.from_environment({}))

    def lease_cli(self, directory, *command, held=""):
        environment = {
            "PATH": os.environ["PATH"],
            "RUSTC_WRAPPER": "",
            "BAUKIT_GATE_ADMISSION": "off",
            "PYTHONPATH": os.environ.get("PYTHONPATH", ""),
            locks.HEAVY_SLOT_DIR_ENV: directory,
            locks.CAPACITY_ENV: "docker-heavy=1",
            locks.HEAVY_SLOT_HELD_ENV: held,
        }
        return subprocess.Popen(
            [
                sys.executable,
                str(SCRIPTS / "gate_locks.py"),
                "lease",
                "docker-heavy",
                "--",
                *command,
            ],
            stdout=subprocess.PIPE,
            text=True,
            env=environment,
        )

    def test_the_lease_command_waits_for_a_slot_and_names_it_to_the_child(self):
        report = 'echo "held=$BAUKIT_HEAVY_SLOT_HELD"'
        with tempfile.TemporaryDirectory() as directory:
            leases = locks.SlotLeases(Path(directory))
            with leases.hold([rule(capacity=1)]):
                process = self.lease_cli(directory, "sh", "-c", report)
                self.assertIn("Waiting for a free docker-heavy slot", process.stdout.readline())
                self.assertIsNone(process.poll())
            output, _ = process.communicate(timeout=20)
        self.assertEqual(process.returncode, 0)
        self.assertTrue(output.endswith(f"held={directory}/docker-heavy.slot-1.lock\n"))

    def test_the_lease_command_skips_a_held_resource_and_keeps_the_exit_code(self):
        with tempfile.TemporaryDirectory() as directory:
            leases = locks.SlotLeases(Path(directory))
            with leases.hold([rule(capacity=1)]) as taken:
                process = self.lease_cli(directory, "sh", "-c", "exit 7", held=str(taken[0].slot))
                process.communicate(timeout=20)
        self.assertEqual(process.returncode, 7)


FAKE_STEPS = [
    "lint fast - always -",
    "unit web - selected -",
    "playwright web unit selected -",
    "android-e2e mobile - selected -",
]


class RunnerLockTests(unittest.TestCase):
    def run_gate(self, failing, *, extra_env=None, settings_text="", steps=FAKE_STEPS):
        directory = tempfile.TemporaryDirectory()
        root = Path(directory.name)
        script = root / "steps.sh"
        trace = root / "trace"
        script.write_text(
            textwrap.dedent(f"""\
            if [ "$1" = --list-steps ]; then
              printf '%s\\n' {" ".join(repr(line) for line in steps)}; exit 0
            fi
            printf '%s start android=%s network=%s\\n' "$2" \\
              "$(python3 -c 'import fcntl,os,sys
d=os.open(sys.argv[1],os.O_RDWR|os.O_CREAT)
try: fcntl.flock(d,fcntl.LOCK_EX|fcntl.LOCK_NB); print(0)
except BlockingIOError: print(1)' "{root}/locks/android.lock")" \\
              "$(python3 -c 'import fcntl,os,sys
d=os.open(sys.argv[1],os.O_RDWR|os.O_CREAT)
try: fcntl.flock(d,fcntl.LOCK_EX|fcntl.LOCK_NB); print(0)
except BlockingIOError: print(1)' "{root}/locks/docker-network.lock")" >> "{trace}"
            case " {" ".join(failing)} " in *" $2 "*) exit 3 ;; esac
        """)
        )
        settings = root / "settings.toml"
        settings.write_text(settings_text)
        (root / "locks").mkdir()
        environment = {
            "PATH": os.environ["PATH"],
            "RUSTC_WRAPPER": "",
            "BAUKIT_GATE_ADMISSION": "off",
            "PYTHONPATH": os.environ.get("PYTHONPATH", ""),
            "BAUKIT_GATE_CORES": "4",
            "BAUKIT_GATE_DISK_FLOOR_GB": "0",
            "BAUKIT_GATE_LOCK_DIR": str(root / "locks"),
            "XDG_CACHE_HOME": str(root / "cache"),
            **(extra_env or {}),
        }
        result = subprocess.run(
            [
                sys.executable,
                str(SCRIPTS / "gate.py"),
                "run",
                "--script",
                f"sh {script}",
                "--settings",
                str(settings),
                "--log-dir",
                str(root / "logs"),
            ],
            cwd=root,
            capture_output=True,
            text=True,
            check=False,
            env=environment,
        )
        lines = trace.read_text().splitlines() if trace.exists() else []
        directory.cleanup()
        return result, lines

    def held_by(self, step_line):
        result, trace = self.run_gate([], steps=[step_line])
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return trace[0].split()[2:], result

    def test_locks_are_held_only_around_resource_steps(self):
        self.assertEqual(self.held_by("lint fast - always -")[0], ["android=0", "network=0"])
        self.assertEqual(self.held_by("unit web - selected -")[0], ["android=0", "network=0"])
        self.assertEqual(self.held_by("playwright web - selected -")[0], ["android=0", "network=0"])
        held, result = self.held_by("android-e2e mobile - selected -")
        self.assertEqual(held, ["android=1", "network=1"])
        self.assertIn(
            "waited 0 s for android.lock, waited 0 s for docker-network.lock", result.stdout
        )

    def slot_files(self, *, steps, failing=(), extra_env=None, settings_text=""):
        with tempfile.TemporaryDirectory() as slots:
            result, trace = self.run_gate(
                list(failing),
                steps=steps,
                settings_text=settings_text,
                extra_env={"BAUKIT_HEAVY_SLOT_DIR": slots, **(extra_env or {})},
            )
            return result, trace, sorted(path.name for path in Path(slots).iterdir())

    def test_a_heavy_step_leases_its_counted_resource_while_it_runs(self):
        body_steps = ["playwright web - selected -", "rust-tests backend - selected -"]
        result, _, files = self.slot_files(steps=body_steps)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(files, ["docker-heavy.slot-1.lock", "emulator-browser.slot-1.lock"])
        self.assertIn("leases: playwright takes one emulator-browser slot of 2", result.stdout)
        self.assertIn("waited 0 s for emulator-browser.slot-1.lock", result.stdout)

    def test_the_steps_of_a_slot_group_share_one_slot(self):
        """At capacity 1 the second step only starts beside the first one with the same slot."""
        steps = [f"{name} {name} - selected -" for name in ("scenario-one", "scenario-two")]
        result, trace, files = self.slot_files(
            steps=steps,
            settings_text=textwrap.dedent("""\
                [quality.resources]
                docker-heavy = ["scenario-one", "scenario-two"]

                [quality.slot_groups]
                scenarios = ["scenario-one", "scenario-two"]
            """),
            extra_env={
                "BAUKIT_GATE_RESOURCE_CAPACITY": "docker-heavy=1",
                "BAUKIT_GATE_SLOT_WAIT_SECONDS": "1",
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual((len(trace), files), (2, ["docker-heavy.slot-1.lock"]))
        self.assertIn(
            "leases: scenario-one takes one docker-heavy slot of 1, shared in scenarios",
            result.stdout,
        )

    def test_a_slot_group_names_steps_and_each_step_once(self):
        for groups, message in (
            ('one = ["nope"]', "quality.slot_groups.one names unknown steps: nope"),
            (
                'one = ["rust-tests"]\ntwo = ["rust-tests"]',
                "quality.slot_groups names rust-tests in one and in two",
            ),
        ):
            with self.subTest(groups=groups):
                result, trace, _ = self.slot_files(
                    steps=["rust-tests backend - selected -"],
                    settings_text=f"[quality.slot_groups]\n{groups}\n",
                )
                self.assertEqual((result.returncode, trace), (2, []))
                self.assertIn(message, result.stderr)

    def test_a_held_slot_is_not_leased_again(self):
        result, _, files = self.slot_files(
            steps=["rust-tests backend - selected -"],
            extra_env={
                "BAUKIT_GATE_RESOURCE_CAPACITY": "docker-heavy=1",
                "BAUKIT_HEAVY_SLOT_HELD": "/elsewhere/docker-heavy.slot-1.lock",
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(files, [])
        self.assertIn(
            "rust-tests takes one docker-heavy slot of 1 (held by the caller)", result.stdout
        )

    def test_a_bad_capacity_fails_before_running(self):
        result, trace, _ = self.slot_files(
            steps=["rust-tests backend - selected -"],
            extra_env={"BAUKIT_GATE_RESOURCE_CAPACITY": "docker-heavy=0"},
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("BAUKIT_GATE_RESOURCE_CAPACITY needs name=N", result.stderr)
        self.assertEqual(trace, [])

    def test_an_affected_plan_takes_no_lease_for_steps_it_does_not_run(self):
        with tempfile.TemporaryDirectory() as directory:
            repository = Path(directory) / "repo"
            (repository / "web").mkdir(parents=True)
            (repository / "web/app.ts").write_text("one\n")
            git = ["git", "-C", str(repository), "-c", "user.name=t", "-c", "user.email=t@t"]
            subprocess.run([*git, "init", "-q"], check=True)
            subprocess.run([*git, "add", "."], check=True)
            subprocess.run([*git, "commit", "-qm", "base"], check=True)
            (repository / "web/app.ts").write_text("two\n")
            slots = Path(directory) / "slots"
            trace = Path(directory) / "trace"
            script = Path(directory) / "steps.sh"
            script.write_text(
                textwrap.dedent(f"""\
                if [ "$1" = --list-steps ]; then
                  printf '%s\\n' 'playwright web - selected -' 'rust-tests backend - selected -'
                  exit 0
                fi
                echo "$2 $BAUKIT_HEAVY_SLOT_HELD" >> "{trace}"
            """)
            )
            settings = Path(directory) / "settings.toml"
            settings.write_text(
                '[quality.affected]\n"web/**" = ["web"]\n"backend/**" = ["backend"]\n'
            )
            result = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPTS / "gate.py"),
                    "run",
                    "--script",
                    f"sh {script}",
                    "--settings",
                    str(settings),
                    "--log-dir",
                    str(Path(directory) / "logs"),
                    "--affected",
                    "HEAD",
                ],
                capture_output=True,
                text=True,
                check=False,
                cwd=repository,
                env={
                    "PATH": os.environ["PATH"],
                    "RUSTC_WRAPPER": "",
                    "BAUKIT_GATE_ADMISSION": "off",
                    "PYTHONPATH": os.environ.get("PYTHONPATH", ""),
                    "BAUKIT_GATE_CORES": "4",
                    "BAUKIT_GATE_DISK_FLOOR_GB": "0",
                    "BAUKIT_GATE_CACHE": "off",
                    "BAUKIT_HEAVY_SLOT_DIR": str(slots),
                    "XDG_CACHE_HOME": str(Path(directory) / "cache"),
                },
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(
                trace.read_text(), f"playwright {slots}/emulator-browser.slot-1.lock\n"
            )
            self.assertEqual(
                sorted(path.name for path in slots.iterdir()), ["emulator-browser.slot-1.lock"]
            )
            self.assertNotIn("rust-tests takes", result.stdout)

    def test_heavy_steps_do_not_start_after_a_fast_lane_failure(self):
        text = '[quality.shared_resources]\ndocker-network = ["playwright"]\n'
        result, trace = self.run_gate(["lint"], settings_text=text)
        self.assertEqual(result.returncode, 1)
        started = {line.split()[0] for line in trace}
        self.assertNotIn("android-e2e", started)
        self.assertNotIn("playwright", started)
        self.assertIn("unit", started)
        self.assertIn("playwright not run (fast lane failed)", result.stdout)
        self.assertIn("android-e2e not run (fast lane failed)", result.stdout)

    def test_without_a_lock_dir_heavy_steps_do_not_wait_for_the_fast_lane(self):
        result, trace = self.run_gate(["lint"], extra_env={"BAUKIT_GATE_LOCK_DIR": ""})
        self.assertEqual(result.returncode, 1)
        self.assertIn("android-e2e", {line.split()[0] for line in trace})
        self.assertNotIn("fast lane failed", result.stdout)

    def test_a_product_resource_takes_the_lock(self):
        result, trace = self.run_gate([], settings_text='[quality.resources]\nandroid = ["unit"]\n')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        held = {line.split()[0]: line.split()[2:] for line in trace}
        self.assertEqual(held["unit"], ["android=1", "network=0"])

    def test_a_product_shared_resource_takes_a_shared_lock(self):
        text = '[quality.shared_resources]\ndocker-network = ["playwright"]\n'
        result, trace = self.run_gate([], settings_text=text)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        held = {line.split()[0]: line.split()[2:] for line in trace}
        self.assertEqual(held["playwright"], ["android=0", "network=1"])
        self.assertIn("playwright takes docker-network shared", result.stdout)

    def test_a_product_creator_resource_takes_a_creator_lock(self):
        text = '[quality.creator_resources]\ndocker-network = ["playwright"]\n'
        result, trace = self.run_gate([], settings_text=text)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        held = {line.split()[0]: line.split()[2:] for line in trace}
        self.assertEqual(held["playwright"][1], "network=1")
        self.assertIn("playwright takes docker-network creator", result.stdout)
        self.assertIn("android-e2e takes android, docker-network creator", result.stdout)

    def test_a_fast_step_after_a_locking_step_fails_before_running(self):
        steps = [
            "android-debug mobile - selected -",
            "build web android-debug selected -",
            "lint fast build always -",
        ]
        result, trace = self.run_gate([], steps=steps)
        self.assertEqual(result.returncode, 2)
        self.assertIn(
            "fast-lane step lint runs after android-debug, which takes locks", result.stderr
        )
        self.assertEqual(trace, [])

    def test_unknown_resource_members_fail(self):
        result, _ = self.run_gate([], settings_text='[quality.resources]\nandroid = ["nope"]\n')
        self.assertEqual(result.returncode, 2)
        self.assertIn(
            "quality.resources, quality.shared_resources and quality.creator_resources "
            "name unknown lanes or steps: nope",
            result.stderr,
        )

    def test_pool_reports_free_cores(self):
        with tempfile.TemporaryDirectory() as pool:
            result, _ = self.run_gate([], extra_env={"BAUKIT_GATE_CORE_POOL": pool})
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertRegex(result.stdout, r"\d of 4 pool cores free")
            self.assertTrue((Path(pool) / "slot-0.lock").exists())
            self.assertFalse((Path(pool) / "slot-4.lock").exists())

    def test_a_resource_step_waits_for_a_held_lock_before_taking_cores(self):
        with tempfile.TemporaryDirectory() as pool:
            lock_dir = Path(pool) / "locks"
            lock_dir.mkdir()
            holder = locks.ResourceLocks(lock_dir)
            with holder.hold(excl("docker-network")):
                outcome = []
                worker = threading.Thread(
                    target=lambda: outcome.append(
                        self.run_gate(
                            [],
                            extra_env={
                                "BAUKIT_GATE_LOCK_DIR": str(lock_dir),
                                "BAUKIT_GATE_CORE_POOL": str(Path(pool) / "cores"),
                            },
                            steps=["android-e2e mobile - selected -"],
                        )
                    )
                )
                worker.start()
                wait_until(lambda: list(holder.queue.glob("*.ticket")), 60)
                waiting_since = time.monotonic()
                time.sleep(1.5)
                self.assertTrue(worker.is_alive())
                self.assertEqual(locks.CorePool(Path(pool) / "cores", 4).available(), 4)
            finish(worker, 30)
            result, _ = outcome[0]
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertGreaterEqual(time.monotonic() - waiting_since, 1.5)
            self.assertRegex(result.stdout, r"waited [1-9]\d* s for docker-network.lock")


class FakeKeeper:
    """Holds the lock like the keeper process, and frees it when the gate finishes."""

    def __init__(self, lock, slots):
        self.lock = lock
        self.finished = 0
        self.problem = ""

    def finish(self, _cut_short):
        self.finished += 1
        if self.finished == 1:
            os.close(self.lock)
        return self.problem


class EmulatorSpanTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.environment = {"XDG_CACHE_HOME": directory.name}
        self.browser = rule("emulator-browser", 1)
        self.leases = locks.SlotLeases(self.root / "slots")

    def span(self):
        lock = locks.EmulatorHostLock.from_environment(self.environment)
        return locks.EmulatorSpan(lock, frozenset({"android-boot", "android-e2e"}), FakeKeeper)

    def enter(self, span, step="android-boot", joins=False):
        return span.enter(
            step,
            "android-e2e",
            lambda *_: joins,
            lambda: self.leases.try_take_each([self.browser]),
        )

    def end(self, span):
        span.close(span.end("android-boot"))

    def test_the_lock_stays_held_between_the_first_and_the_last_step(self):
        first, second = self.span(), self.span()
        self.assertIs(self.enter(first), locks.SpanEntry.ENTERED)
        first.leave("android-boot")
        self.leases = locks.SlotLeases(self.root / "other-slots")
        self.assertIs(self.enter(second, joins=True), locks.SpanEntry.HOST)
        self.assertEqual(self.leases.free(self.browser), 1)
        self.assertIs(self.enter(first, "android-e2e", joins=True), locks.SpanEntry.ENTERED)
        first.leave("android-e2e")
        self.end(first)
        self.assertIs(self.enter(second), locks.SpanEntry.ENTERED)
        self.end(second)

    def test_a_step_that_does_not_belong_to_the_span_waits_for_its_end(self):
        span = self.span()
        self.enter(span)
        self.assertIs(self.enter(span, "conformance"), locks.SpanEntry.OWN_STEPS)
        span.leave("android-boot")
        self.end(span)
        self.assertIs(self.enter(span, "conformance"), locks.SpanEntry.ENTERED)

    def test_a_running_step_keeps_the_span(self):
        span = self.span()
        self.enter(span)
        self.enter(span, "smoke", joins=True)
        span.leave("android-boot")
        self.end(span)
        self.assertTrue(span.is_open())
        self.assertEqual(span.keeper.finished, 0)
        span.leave("smoke")
        self.end(span)
        self.assertFalse(span.is_open())

    def test_no_step_joins_a_span_that_ended(self):
        span = self.span()
        self.enter(span)
        self.enter(span, "smoke", joins=True)
        span.end("android-boot")
        self.assertIs(self.enter(span, "android-e2e", joins=True), locks.SpanEntry.OWN_STEPS)

    def test_only_the_steps_of_a_starter_end_its_span(self):
        span = self.span()
        self.enter(span)
        span.leave("android-boot")
        self.assertIsNone(span.end("conformance"))
        self.assertIs(self.enter(span, "android-e2e", joins=True), locks.SpanEntry.ENTERED)

    def test_closing_twice_keeps_the_next_span(self):
        span = self.span()
        self.enter(span)
        span.leave("android-boot")
        keeper = span.end("android-boot")
        span.close(keeper)
        self.enter(span)
        span.close(keeper)
        self.assertTrue(span.is_open())
        self.assertEqual(keeper.finished, 1)

    def test_the_failure_of_a_keeper_stays_known(self):
        span = self.span()
        self.enter(span)
        span.keeper.problem = "left: emulator"
        span.leave("android-boot")
        self.end(span)
        self.assertEqual(span.failure, "left: emulator")

    def test_only_steps_in_the_span_report_to_its_keeper(self):
        span = self.span()
        self.enter(span)
        self.assertIs(span.keeper_of("android-boot"), span.keeper)
        self.assertIsNone(span.keeper_of("conformance"))

    def test_the_span_holds_its_slot_until_it_ends_and_every_borrower_is_done(self):
        span, other = self.span(), self.span()
        self.assertIs(self.enter(span), locks.SpanEntry.ENTERED)
        self.assertIs(self.enter(other), locks.SpanEntry.SLOTS)
        loans = locks.Loans(span.borrow, preferred=False)
        with self.leases.hold([self.browser], loans) as taken:
            self.assertEqual(taken[0].slot, self.leases.slot("emulator-browser", 1))
            with contextlib.ExitStack() as stack:
                self.assertIsNone(span.borrow("emulator-browser", stack))
            span.leave("android-boot")
            self.end(span)
            self.assertEqual(self.leases.free(self.browser), 0)
        self.assertEqual(self.leases.free(self.browser), 1)

    def test_a_step_of_the_span_prefers_its_slot_over_a_free_one(self):
        browser = rule("emulator-browser", 2)
        span = self.span()
        self.enter(span)
        with self.leases.hold([browser], locks.Loans(span.borrow, preferred=True)):
            self.assertEqual(self.leases.free(browser), 1)

    def test_an_own_session_is_recognised_through_a_symlink(self):
        (self.root / "real").mkdir()
        (self.root / "link").symlink_to(self.root / "real")
        environment = {**self.environment, locks.QA_STATE_DIR_ENV: str(self.root / "link/.qa")}
        lock = locks.EmulatorHostLock.from_environment(environment)
        lock.path.parent.mkdir(parents=True)
        started = locks.Process.of(os.getpid()).started
        for key, state_dir, own in (
            ("pid", "real/.qa", True),
            ("pid", "other/.qa", False),
            ("keeper", "real/.qa", False),
        ):
            holder = {
                key: str(os.getpid()),
                "started": started,
                "state_dir": str(self.root / state_dir),
            }
            lock.path.write_text(json.dumps(holder))
            self.assertIs(lock.held_by_own_session(), own, holder)

    def test_a_holder_that_ended_is_not_believed(self):
        lock = locks.EmulatorHostLock.from_environment(self.environment)
        lock.path.parent.mkdir(parents=True)
        holder = {"pid": str(os.getpid()), "started": "earlier", "state_dir": str(lock.state_dir)}
        lock.path.write_text(json.dumps(holder))
        self.assertEqual(lock.holder(), {})
        self.assertFalse(lock.held_by_own_session())
        self.assertEqual(locks.describe_holder(lock.holder()), "another project")

    def test_the_wait_limit_counts_one_holder_and_the_message_repeats(self):
        lock = locks.EmulatorHostLock.from_environment(self.environment)
        limit = lock.wait_seconds
        first, second = {"pid": "1"}, {"pid": "2"}
        with unittest.mock.patch.object(locks.time, "monotonic") as clock:
            clock.return_value = 1000.0
            wait = locks.HolderWait(limit)
            self.assertFalse(wait.outlasts(first))
            self.assertTrue(wait.is_news("busy"))
            clock.return_value += limit - 1
            self.assertFalse(wait.outlasts(first))
            self.assertTrue(wait.is_news("busy"))
            self.assertFalse(wait.is_news("busy"))
            self.assertFalse(wait.outlasts(second))
            clock.return_value += limit - 1
            self.assertFalse(wait.outlasts(second))
            clock.return_value += 1
            self.assertTrue(wait.outlasts(second))

    def test_a_slot_wait_ends_and_names_the_holder(self):
        docker = rule("docker-heavy", 1)
        with self.leases.hold([docker]):
            waiting = locks.SlotLeases(self.root / "slots", wait_seconds=0)
            with (
                self.assertRaisesRegex(
                    locks.SlotWaitError, rf"docker-heavy slot, held by \S+ \(pid {os.getpid()}\)"
                ),
                waiting.hold([self.browser, docker]),
            ):
                self.fail("the held slot was leased twice")
            self.assertEqual(waiting.free(self.browser), 1)

    def test_a_cancelled_slot_wait_ends(self):
        with (
            self.leases.hold([self.browser]),
            self.assertRaisesRegex(locks.SlotWaitError, "interrupted"),
            self.leases.hold([self.browser], cancelled=lambda: True),
        ):
            self.fail("the held slot was leased twice")

    def test_a_partial_set_of_slots_is_given_back(self):
        docker = rule("docker-heavy", 1)
        with self.leases.hold([docker]):
            self.assertIsNone(self.leases.try_take_each([self.browser, docker]))
            self.assertEqual(self.leases.free(self.browser), 1)

    def test_a_gate_inside_a_step_leaves_the_lock_to_the_outer_gate(self):
        environment = {**self.environment, locks.EMULATOR_HOST_ENV: "held"}
        self.assertIsNone(locks.EmulatorHostLock.from_environment(environment))


if __name__ == "__main__":
    unittest.main()
