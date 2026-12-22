"""A stop signal at any command of the Android scripts leaves no emulator, lease or lock behind.

The shell traces each command and the trace prompt runs `signal_at`, which sends the signal to the
process group at the commands the test names. So a signal arrives at a known command, on a loaded
host too, and like Ctrl-C it also ends the program the shell waits for.

At a few commands bash cannot parse its trap while it expands the prompt and reports a missing
parenthesis. That comes from the trace alone, so the test repeats the run one command later.
"""

import contextlib
import fcntl
import os
import re
import signal
import subprocess
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, replace

import test_android_broker as broker
import test_android_qa as qa
import test_android_warm_pool as warm_pool
from process_runner import start_process

SIGNALS = ("TERM", "INT", "HUP")
SIGNAL_POINTS = 8
SECOND_SIGNAL_DISTANCES = (1, 3, 6, 10, 17, 30)
PARALLEL_RUNS = 4
TRACE_RETRIES = 12
RUN_SECONDS = 90
END_SECONDS = 15
TRAP_CUT_OFF_BY_THE_PROMPT = re.compile(r"unexpected EOF while looking for")
SIGNAL_AT = """#!/bin/sh
trap '' INT TERM HUP
cd "$SIGNALS_STATE"
echo command >> commands
number=$(wc -l < commands)
[ -z "$(ls left)" ] || [ -e first-left ] || echo "$number" > first-left
for at in $STOP_AT; do
  if [ "$number" -ge "$at" ] && mkdir "sent-$at" 2>/dev/null; then
    kill "-$STOP_SIGNAL" "-$(cat group)"
  fi
done
"""
IN_ITS_OWN_GROUP = ["sh", "-c", 'echo $$ > "$SIGNALS_STATE/group"; exec "$@"', "sh"]
# Ctrl-C reaches an emulator as well, but only the script's own stop is sure to end it.
EMULATOR = r"""
trap '' INT TERM HUP
while [[ "$1" != -port ]]; do shift; done
echo '{}' >> "$EVENTS"
touch "$EVENTS.alive-$2" "$SIGNALS_STATE/left/emulator"
while [[ -e "$EVENTS.alive-$2" ]] && kill -0 "$TEST_RUNNER_PID"; do sleep 0.02; done
rm -f "$SIGNALS_STATE/left/emulator"
"""
PRUEFSTAND = r"""
trap '' INT HUP
case "$1" in
  lease)
    trap 'rm -f "$SIGNALS_STATE/left/lease"; exit 0' TERM
    touch "$SIGNALS_STATE/left/lease"
    echo "ANDROID_SERIAL=127.0.0.1:41001 LEASE_ID=lease-1 EXPIRES_AT=2026-11-24T12:00:00Z"
    [[ "$*" == *--port-forward* ]] || { trap - TERM; exit 0; }
    while kill -0 "$TEST_RUNNER_PID"; do sleep 0.02; done ;;
  release) rm -f "$SIGNALS_STATE/left/lease" ;;
esac
"""
DEVICE_LOG = r"""
if [[ "$*" == *'logcat -v threadtime' ]]; then
  trap '' INT HUP
  trap 'rm -f "$SIGNALS_STATE/left/logcat"; exit 0' TERM
  touch "$SIGNALS_STATE/left/logcat"
  echo '01-01 10:00:00.000 690 730 I ActivityManager: Start proc 1:dev.baukit.test/u0a1'
  while kill -0 "$TEST_RUNNER_PID"; do sleep 0.02; done
fi
"""
MAKE = """
case "$*" in
  *-down) rm -f "$SIGNALS_STATE/left/emulator" ;;
  *-live) ;;
  *) touch "$SIGNALS_STATE/left/emulator" ;;
esac
"""


@dataclass
class Run:
    status: int
    left: list[str]
    commands: int
    first_left: int
    errors: str


def own_emulators(project):
    return ["bash", "-x", str(project.scripts / "android-env.sh"), "boot"]


def forwarded_lease(project):
    project.executable(project.tools / "pruefstand", PRUEFSTAND)
    project.environment |= {
        "BAUKIT_QA_DEVICE_BROKER": broker.BROKER,
        "BAUKIT_QA_DEVICE_PORT_FORWARD": "lab",
    }
    project.events.write_text("{}\n")
    project.attached.touch()
    return ["bash", "-x", str(project.scripts / "android-env.sh"), "boot"]


def lease_script(project):
    boot = forwarded_lease(project)
    del project.environment["BAUKIT_QA_DEVICE_PORT_FORWARD"]
    return [*boot[:-1], "lease"]


def warm_pool_lease(project):
    project.environment |= {
        "BAUKIT_QA_ANDROID_WARM_POOL": "1",
        "BAUKIT_QA_ANDROID_POOL_DIR": str(project.root / "pool"),
        "BAUKIT_QA_ANDROID_POOL_SIZE": "1",
        "BAUKIT_QA_ANDROID_POOL_BASE_PORT": "5556",
        "BAUKIT_QA_ANDROID_WIFI": "0",
        "POOL_STATE": str(project.signals),
    }
    project.executable(project.sdk / "platform-tools/adb", warm_pool.WARM_POOL_ADB)
    project.executable(project.sdk / "emulator/emulator", warm_pool.WARM_POOL_EMULATOR)
    return ["bash", "-x", str(project.scripts / "android-env.sh"), "boot"]


def maestro_run(project):
    (project.state / "android-serial").write_text("emulator-5556\n")
    project.attached.touch()
    flows = project.mobile / ".maestro"
    flows.mkdir()
    for name in ("config.yaml", "a.yaml"):
        (flows / name).write_text("appId: test\n")
    project.executable(project.tools / "maestro", "")
    adb = project.sdk / "platform-tools/adb"
    adb.write_text(adb.read_text().replace("set -eu\n", f"set -eu\n{DEVICE_LOG}", 1))
    return ["bash", "-x", str(project.scripts / "run-maestro.sh"), "android"]


def e2e_target(project):
    makefile = (qa.TEMPLATES / "Makefile").read_text()
    recipe = makefile[makefile.index("e2e-android:\n") : makefile.index("\ne2e-ios:")]
    (project.mobile / "Makefile").write_text(recipe)
    project.executable(project.tools / "make", MAKE)
    project.executable(project.tools / "traced-sh", 'exec sh -x "$@"\n')
    variables = [f"MAKE={project.tools / 'make'}", f"SHELL={project.tools / 'traced-sh'}"]
    return ["/usr/bin/make", "-C", str(project.mobile), "e2e-android", *variables]


def left_behind(project):
    left = [path.name for path in (project.signals / "left").iterdir()]
    left += [path.name for path in project.state.glob("logcat.*")]
    left += [path.name for path in project.root.glob("pool/slot-*.lease")]
    pool_pid = project.root / "pool/slot-0.pid"
    left += [
        path.name for path in project.signals.glob("running-emulator-*") if not pool_pid.exists()
    ]
    lock = project.root / "xdg-cache/baukit/android-emulators.lock"
    if lock.exists():
        with lock.open("a") as holder:
            try:
                fcntl.flock(holder, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                left.append("the host lock")
    return left


class AndroidSignalTests(unittest.TestCase):
    def project(self):
        project = qa.AndroidQaTests()
        project.setUp()
        project.prepare_start()
        project.signals = project.root / "signals"
        (project.signals / "left").mkdir(parents=True)
        project.executable(project.tools / "signal_at", "")
        (project.tools / "signal_at").write_text(SIGNAL_AT)
        project.executable(project.sdk / "emulator/emulator", EMULATOR)
        project.environment |= {
            "SIGNALS_STATE": str(project.signals),
            "PS4": "@$(signal_at)",
            "BAUKIT_QA_ANDROID_EMULATORS": "1",
        }
        return project

    def run_script(self, prepare, name="TERM", stop_at=()):
        project = self.project()
        try:
            return self.run_in(project, prepare(project), name, stop_at)
        finally:
            project.doCleanups()

    def run_in(self, project, command, name, stop_at):
        environment = {"STOP_SIGNAL": name, "STOP_AT": " ".join(map(str, stop_at))}
        errors = project.root / "stderr"
        with errors.open("w") as stderr:
            process = start_process(
                [*IN_ITS_OWN_GROUP, *command],
                env={**project.environment, **environment},
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=stderr,
                start_new_session=True,
            )
        try:
            status = process.wait(RUN_SECONDS)
            gives_up = time.monotonic() + (END_SECONDS if stop_at else 0)
            while (left := left_behind(project)) and time.monotonic() < gives_up:
                time.sleep(0.05)
        finally:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGKILL)
            process.wait()
        first = project.signals / "first-left"
        return Run(
            status,
            left,
            len((project.signals / "commands").read_text().splitlines()),
            int(first.read_text()) if first.exists() else 0,
            errors.read_text(),
        )

    def assert_cleans_up(self, prepare, *, always_cleans=False):
        whole = self.run_script(prepare)
        self.assertEqual(whole.status, 0, whole.errors[-3000:])
        self.assertEqual(bool(whole.left), not always_cleans, whole.left)
        start = max(whole.first_left - 5, 1)
        step = max((whole.commands - start) // SIGNAL_POINTS, 1)
        points = range(start, whole.commands, step)
        runs = [
            (SIGNALS[index % len(SIGNALS)], (point, *second))
            for index, point in enumerate(points)
            for second in (
                (),
                (point + SECOND_SIGNAL_DISTANCES[index % len(SECOND_SIGNAL_DISTANCES)],),
            )
        ]
        with ThreadPoolExecutor(PARALLEL_RUNS) as pool:
            results = list(pool.map(lambda run: self.run_interrupted(prepare, *run), runs))
        interrupted = [result for result in results if result.status]
        for (name, stop_at), result in zip(runs, results, strict=True):
            with self.subTest(signal=name, commands=stop_at, of=whole.commands):
                self.assertEqual(result.left if result.status else [], [], result.errors[-3000:])
        self.assertGreater(len(interrupted), len(runs) // 2)

    def run_interrupted(self, prepare, name, stop_at):
        for later in range(TRACE_RETRIES):
            result = self.run_script(prepare, name, [point + later for point in stop_at])
            if not TRAP_CUT_OFF_BY_THE_PROMPT.search(result.errors):
                break
        else:
            return replace(result, status=0)
        return result

    def test_the_start_of_own_emulators(self):
        self.assert_cleans_up(own_emulators)

    def test_the_start_on_forwarded_leases(self):
        self.assert_cleans_up(forwarded_lease)

    def test_the_lease_script(self):
        self.assert_cleans_up(lease_script)

    def test_the_start_on_the_warm_pool(self):
        self.assert_cleans_up(warm_pool_lease)

    def test_a_maestro_run(self):
        self.assert_cleans_up(maestro_run, always_cleans=True)

    def test_the_e2e_target(self):
        self.assert_cleans_up(e2e_target, always_cleans=True)
