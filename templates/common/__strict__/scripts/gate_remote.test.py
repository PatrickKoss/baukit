import contextlib
import importlib.util
import io
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import textwrap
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


remote = load("gate_remote")
host_side = sys.modules["gate_remote_host"]

WAIT_SECONDS = 30
BUSY = "99.00 99.00 99.00 99/100 1\n"
QUIET = "0.00 0.00 0.00 0/100 1\n"
CHECKER = f"PYTHONPATH={os.pathsep.join(sys.path)} {sys.executable} {SCRIPTS / 'gate_counts.py'}"

# An ssh whose hosts are folders. The command runs outside the tree of this process, as on another
# machine: it goes on when the client dies and sees only its closed pipes. With a file `half-open`
# in the host's home, the pipes stay open after the client ends, like a connection that broke
# without a word; a file `cut` then ends the client.
SSH = r"""
import os, subprocess, sys, threading, time
from pathlib import Path

root = Path(__file__).resolve().parent.parent
arguments = sys.argv[1:]
options = []
while arguments[0] == "-o":
    options.append(arguments[1])
    arguments = arguments[2:]
destination, *command = arguments
if command[0] == "--":
    command = command[1:]
with (root / "ssh.log").open("a") as log:
    log.write(repr([options, destination, sorted(os.environ)]) + "\n")
home = root / "hosts" / destination
if not home.is_dir():
    sys.exit(f"ssh: connect to host {destination}: No route to host")
environment = {"HOME": str(home), "USER": "gate", "PATH": f"{home}/bin:{os.defpath}"}
pipes = {name: os.pipe() for name in ("stdin", "stdout", "stderr", "status")}
ours = [pipes["stdin"][1], pipes["stdout"][0], pipes["stderr"][0], pipes["status"][0]]
theirs = [pipes["stdin"][0], pipes["stdout"][1], pipes["stderr"][1], pipes["status"][1]]
if os.fork() == 0:
    os.setsid()
    if os.fork():
        os._exit(0)
    if not (home / "half-open").exists():
        for end in ours:
            os.close(end)
    null = os.open(os.devnull, os.O_RDWR)
    for standard in range(3):
        os.dup2(null, standard)
    streams = dict(stdin=theirs[0], stdout=theirs[1], stderr=theirs[2])
    result = subprocess.run(
        ["sh", "-c", " ".join(command)], cwd=home, env=environment, check=False, **streams
    )
    os.write(theirs[3], str(result.returncode).encode())
    os._exit(0)
os.wait()
for end in theirs:
    os.close(end)


def copy(source, target):
    while data := os.read(source, 65536):
        try:
            os.write(target, data)
        except OSError:
            return


def send():
    copy(0, ours[0])
    os.close(ours[0])


def watch():
    while not (home / "cut").exists():
        time.sleep(0.05)
    os._exit(255)


threading.Thread(target=send, daemon=True).start()
threading.Thread(target=watch, daemon=True).start()
readers = [
    threading.Thread(target=copy, args=pair, daemon=True) for pair in ((ours[1], 1), (ours[2], 2))
]
for reader in readers:
    reader.start()
status = os.read(ours[3], 16)
for reader in readers:
    reader.join(2)
os._exit(int(status or 255))
"""

# `systemd-run --scope` becomes the command, so the scope is the process group of this process.
SYSTEMD_RUN = r"""
import os, sys
from pathlib import Path

units = Path.home() / "units"
units.mkdir(exist_ok=True)
end = sys.argv.index("--")
unit = next(word.partition("=")[2] for word in sys.argv[:end] if word.startswith("--unit="))
with (units / "log").open("a") as log:
    log.write(" ".join(sys.argv[1:end]) + "\n")
os.setsid()
cgroup = units / "cgroup"
cgroup.mkdir(exist_ok=True)
(cgroup / "cgroup.procs").write_text(f"{os.getpid()}\n")
(cgroup / "memory.events").write_text("oom 0\noom_kill 0\n")
(units / f"{unit}.scope").write_text(str(os.getpid()))
os.execvp(sys.argv[end + 1], sys.argv[end + 1 :])
"""

SYSTEMCTL = r"""
import fnmatch, os, signal, sys, time
from pathlib import Path

units = Path.home() / "units"
verb, name = sys.argv[2], sys.argv[-1]
result = units / "result"
if verb == "show" and "--property=ControlGroup" in sys.argv:
    print("/../../.." + str(units / "cgroup"))
elif verb == "show":
    print("Result=" + (result.read_text() if result.exists() else "success"))
    print("ActiveState=inactive")
elif verb == "list-units":
    for unit in units.glob("*.scope"):
        if fnmatch.fnmatch(unit.name, name):
            print(unit.name, "loaded active running")
elif verb == "stop":
    group = int((units / name).read_text())
    for signum in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.killpg(group, signum)
        except ProcessLookupError:
            break
        time.sleep(0.2)
    (units / name).unlink()
elif verb == "reset-failed":
    result.unlink(missing_ok=True)
"""

DOCKER = r"""
import json, sys
from pathlib import Path

state = Path(__file__).with_name("containers.json")
containers = json.loads(state.read_text())
match sys.argv[1:]:
    case ["ps", *_]:
        print("\n".join(containers))
    case ["inspect", name]:
        print(json.dumps([{"Id": name, **containers[name]}]))
    case ["rm", *_, name]:
        del containers[name]
        state.write_text(json.dumps(containers))
"""

STEPS = r"""
if [ "$1" = --list-steps ]; then
  cat <<'LIST'
install web - always -
rust-tests web install selected -
android-boot android install selected -
LIST
  exit 0
fi
echo "$2" >> "$HOME/ran"
counts=$BAUKIT_GATE_LOG_DIR/counts/$2
mkdir -p "$BAUKIT_GATE_LOG_DIR/counts"
rm -f "$counts" "$counts.json"
count() { BAUKIT_GATE_COUNTS=$counts CHECKER "$@"; }
case $2 in
  rust-tests) . ./rust-tests.sh ;;
  *) count uncounted "prepares" ;;
esac
count finish "$2" settings.toml
"""

TESTS = r"""
echo "tests in $PWD, shard ${BAUKIT_GATE_SHARD:-none}"
env | sort > "$HOME/environment"
if [ -f "$HOME/hang" ]; then
  sh -c 'echo $$ >> "$HOME/pids"; exec sleep 600' &
  echo $$ >> "$HOME/pids"
  wait
fi
[ ! -f "$HOME/fail" ] || exit 3
case ${BAUKIT_GATE_SHARD:-} in
  "") count checked 9 tests ;;
  1/2) count checked 5 tests; count shard 5 of 9 tests ;;
  2/2) . "$HOME/second.sh" ;;
esac
"""
SECOND = "count checked 4 tests; count shard 4 of 9 tests\n"


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    state = Path(f"/proc/{pid}/stat")
    return not state.exists() or state.read_text().rpartition(")")[2].split()[0] != "Z"


def until(condition, what):
    deadline = time.monotonic() + WAIT_SECONDS
    while time.monotonic() < deadline:
        if found := condition():
            return found
        time.sleep(0.05)
    raise AssertionError(f"timed out: {what}")


def write_program(path, body):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"#!{sys.executable}\n{body}")
    path.chmod(0o755)


class RemoteGateCase(unittest.TestCase):
    """Real gate runs against hosts behind the fake ssh."""

    def setUp(self):
        self.addCleanup(signal.signal, signal.SIGINT, signal.getsignal(signal.SIGINT))
        signal.signal(signal.SIGINT, signal.default_int_handler)
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.addCleanup(self.stop_leftovers)
        self.repository = self.root / "repository"
        self.home = self.root / "home"
        self.home.mkdir()
        write_program(self.root / "bin/ssh", SSH)
        self.host("builder")
        self.hosts_file("builder")
        self.load(BUSY)
        (self.root / "proc/meminfo").write_text("MemTotal: 1000 kB\nMemAvailable: 900 kB\n")
        self.write(".gitignore", "logs/\n")
        self.write("steps.sh", STEPS.replace("CHECKER", CHECKER))
        self.write("rust-tests.sh", TESTS)
        self.settings()
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "gate@example.invalid")
        self.git("config", "user.name", "gate")
        self.commit()

    def stop_leftovers(self):
        for file in self.root.glob("**/pids"):
            for pid in filter(alive, map(int, file.read_text().split())):
                os.kill(pid, signal.SIGKILL)

    def git(self, *arguments):
        subprocess.run(["git", *arguments], cwd=self.repository, check=True, capture_output=True)

    def write(self, path, text):
        self.repository.mkdir(exist_ok=True)
        (self.repository / path).write_text(text)

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-qm", "change")

    def load(self, loadavg):
        (self.root / "proc").mkdir(exist_ok=True)
        (self.root / "proc/loadavg").write_text(loadavg)

    def host(self, name, version="1.0"):
        home = self.root / "hosts" / name
        write_program(home / "bin/systemd-run", SYSTEMD_RUN)
        write_program(home / "bin/systemctl", SYSTEMCTL)
        (home / "bin/python3").write_text(f'#!/bin/sh\nexec {sys.executable} "$@"\n')
        (home / "bin/python3").chmod(0o755)
        write_program(home / "bin/compiler", f"print({version!r})\n")
        write_program(home / "bin/docker", DOCKER)
        (home / "bin/containers.json").write_text("{}")
        (home / "second.sh").write_text(SECOND)
        return home

    def hosts_file(self, *names, **keys):
        extra = "".join(f"{key} = {json.dumps(value)}\n" for key, value in keys.items())
        text = "".join(f'[[host]]\nssh = "{name}"\n{extra}' for name in names)
        (self.root / "gate-hosts.toml").write_text(text)

    def settings(self, step="", table="[gate.remote.rust-tests]\nmemory-gib = 1\n", floor_gb=0):
        self.write(
            "settings.toml",
            f"[quality.disk]\nfloor_gb = {floor_gb}\n"
            "[quality.admission]\nmax_wait_seconds = 0\nsettle_seconds = 0\njitter_seconds = 0\n"
            f'[quality.cache.probes]\ncompiler = "compiler"\n{table}{step}',
        )

    def start(self, *extra, **environment):
        write_program(self.root / "bin/compiler", "print('local 1.0')\n")
        command = [sys.executable, str(SCRIPTS / "gate.py"), "run", "--script", "sh steps.sh"]
        command += ["--settings", "settings.toml", "--log-dir", "logs", *extra]
        gate = subprocess.Popen(
            command,
            cwd=self.repository,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            start_new_session=True,
            env={
                "PATH": f"{self.root / 'bin'}{os.pathsep}{os.environ['PATH']}",
                "RUSTC_WRAPPER": "",
                "HOME": str(self.home),
                "XDG_CACHE_HOME": str(self.root / "cache"),
                "PYTHONPATH": os.pathsep.join(sys.path),
                "PYTHONDONTWRITEBYTECODE": "1",
                "BAUKIT_GATE_CORES": "4",
                "BAUKIT_GATE_DISK_FLOOR_GB": "0",
                "BAUKIT_GATE_HOST_PROC": str(self.root / "proc"),
                "BAUKIT_GATE_HOSTS": str(self.root / "gate-hosts.toml"),
                "BAUKIT_GATE_INTERRUPT_GRACE_SECONDS": "5",
                **environment,
            },
        )
        self.addCleanup(self.end, gate)
        return gate

    def end(self, gate):
        with contextlib.suppress(ProcessLookupError):
            os.killpg(gate.pid, signal.SIGKILL)
        gate.wait()
        gate.stdout.close()

    def run_gate(self, *extra, **environment):
        process = self.start(*extra, **environment)
        output, _ = process.communicate(timeout=120)
        return process.returncode, output

    def passing_run(self, *extra, **environment):
        code, output = self.run_gate(*extra, **environment)
        self.assertEqual(code, 0, output)
        return output

    def failing_run(self, *extra, **environment):
        code, output = self.run_gate(*extra, **environment)
        self.assertEqual(code, 1, output)
        return output

    def ran(self, home=None):
        file = (home or self.home) / "ran"
        return file.read_text().split() if file.exists() else []

    def connections(self):
        log = self.root / "ssh.log"
        return log.read_text().splitlines() if log.exists() else []


KILLED_TRY = r"""
units=$HOME/units
echo "${CARGO_BUILD_JOBS:-none} ${BAUKIT_GATE_LOST_SECONDS:-0}" >> "$HOME/tries"
{ ls "$TMPDIR"; ls "$BAUKIT_GATE_LOG_DIR/counts"; ls -d partial 2>/dev/null; } >> "$HOME/found"
[ "${CARGO_BUILD_JOBS:-0}" -gt ENOUGH ] || { count checked 9 tests; return 0; }
touch "$TMPDIR/left" partial
count checked 3 tests
"$HOME/bin/PROGRAM" -c "import time; held = bytearray(50_000_000); time.sleep(60)" &
echo $! >> "$HOME/pids"
echo $! >> "$units/cgroup/cgroup.procs"
sleep 2
echo "oom_kill 1" > "$units/cgroup/memory.events"
sleep 0.5
kill -9 $!
sleep 0.5
printf oom-kill > "$units/result"
exit 137
"""


class KilledBuildTests(RemoteGateCase):
    def setUp(self):
        super().setUp()
        self.builder = self.root / "hosts/builder"
        for program in ("rustc", "integration"):
            (self.builder / "bin" / program).symlink_to(sys.executable)

    def tries(self, program="rustc", enough=1, jobs=5, passes=True):
        self.write(
            "rust-tests.sh",
            KILLED_TRY.replace("PROGRAM", program).replace("ENOUGH", str(enough)),
        )
        table = "[gate.remote.rust-tests]\nmemory-gib = 8\n"
        self.settings(step=f"workers = {jobs}\n", table=table)
        self.commit()
        output = self.passing_run() if passes else self.failing_run()
        return output, [line.split() for line in (self.builder / "tries").read_text().splitlines()]

    def test_a_killed_build_runs_again_with_fewer_jobs_until_it_fits(self):
        output, tries = self.tries(jobs=4)
        self.assertEqual([jobs for jobs, _ in tries], ["4", "2", "1"])
        self.assertIn("rust-tests passed on builder", output)
        self.assertIn("checked 9, skipped 0", output)
        self.assertIn(
            "gate: rust-tests ran again on builder, because its build went over the memory limit, "
            "and ended with 1 cargo job; set workers or a higher memory-gib in "
            "[gate.remote.rust-tests]",
            output,
        )
        lost = [int(seconds) for _, seconds in tries]
        self.assertEqual(lost[0], 0)
        self.assertLess(lost[1], lost[2])
        log = (self.repository / "logs/web.log").read_text()
        self.assertIn(
            "gate: the build of rust-tests went over its memory limit on builder with 4 cargo "
            "jobs, it runs again with 2",
            log,
        )
        steps = json.loads((self.repository / "logs/timings.json").read_text())["steps"]
        (step,) = [step for step in steps if step["name"] == "rust-tests"]
        self.assertEqual(step["rerun_jobs"], {"builder": 1})
        self.assertGreaterEqual(step["seconds"], lost[2])

    def test_the_second_try_finds_nothing_of_the_first(self):
        self.tries(jobs=2)
        found = (self.builder / "found").read_text().split()
        self.assertEqual(found, ["install", "install.json"] * 2)

    def test_a_test_that_needs_too_much_memory_fails_the_step(self):
        output, tries = self.tries(program="integration", passes=False)
        self.assertEqual(len(tries), 1)
        self.assertIn("rust-tests went over its memory limit on builder", output)
        self.assertNotIn("ran again", output)

    def test_a_kill_that_nobody_can_explain_fails_the_step(self):
        write_program(
            self.builder / "bin/systemctl", SYSTEMCTL.replace('units / "cgroup"', 'units / "gone"')
        )
        _, tries = self.tries(passes=False)
        self.assertEqual(len(tries), 1)

    def test_a_build_killed_with_one_job_fails_the_step(self):
        output, tries = self.tries(enough=0, jobs=2, passes=False)
        self.assertEqual([jobs for jobs, _ in tries], ["2", "1"])
        self.assertIn("rust-tests went over its memory limit on builder", output)
        self.assertIn("and ended with 1 cargo job;", output)


class RunTests(RemoteGateCase):
    def test_a_busy_host_sends_the_step_and_streams_its_log(self):
        builder = self.root / "hosts/builder"
        output = self.passing_run()
        self.assertIn("remote: rust-tests may run on builder while this host is busy", output)
        self.assertRegex(output, r"rust-tests leaves this host: load .* per core")
        self.assertRegex(output, r"rust-tests passed on builder in \d+ s; checked 9, skipped 0")
        self.assertEqual(self.ran(builder), ["install", "rust-tests"])
        self.assertNotIn("rust-tests", self.ran())
        log = (self.repository / "logs/web.log").read_text()
        self.assertIn(f"tests in {builder}/.cache/baukit/gate-remote/", log)
        steps = json.loads((self.repository / "logs/timings.json").read_text())["steps"]
        self.assertEqual(
            {step["name"]: step["hosts"] for step in steps if step["hosts"]},
            {"rust-tests": ["builder"]},
        )
        self.assertNotIn("rust-tests", (self.repository / "logs/step-seconds.txt").read_text())

    def test_a_quiet_host_keeps_the_step(self):
        self.load(QUIET)
        self.passing_run()
        self.assertIn("rust-tests", self.ran())
        self.assertEqual(self.ran(self.root / "hosts/builder"), [])

    def test_prefer_runs_on_a_quiet_host_and_without_admission(self):
        builder = self.root / "hosts/builder"
        self.load(QUIET)
        self.passing_run("--no-cache", BAUKIT_GATE_REMOTE="auto")
        self.assertIn("rust-tests", self.ran())
        self.assertEqual(self.ran(builder), [])
        (self.home / "ran").unlink()
        output = self.passing_run("--no-cache", BAUKIT_GATE_REMOTE="prefer")
        self.assertIn("remote: rust-tests try builder first (BAUKIT_GATE_REMOTE=prefer)", output)
        self.assertIn("rust-tests leaves this host: BAUKIT_GATE_REMOTE=prefer", output)
        self.assertIn("rust-tests passed on builder", output)
        self.assertNotIn("rust-tests", self.ran())
        self.assertEqual(self.ran(builder), ["install", "rust-tests"])
        (builder / "ran").unlink()
        no_admission = self.passing_run(
            "--no-cache", BAUKIT_GATE_REMOTE="PREFER", BAUKIT_GATE_ADMISSION="off"
        )
        self.assertIn("rust-tests passed on builder", no_admission)
        self.assertEqual(self.ran(builder), ["install", "rust-tests"])
        self.assertNotIn("rust-tests", self.ran())

    def test_prefer_falls_back_locally_when_no_host_is_free(self):
        self.load(QUIET)
        self.hosts_file("builder", lock=str(self.root / "shared.lock"))
        holder = subprocess.Popen(
            ["flock", str(self.root / "shared.lock"), "sh", "-c", "echo held; read -r _"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        self.assertEqual(holder.stdout.readline(), "held\n")
        output = self.passing_run(BAUKIT_GATE_REMOTE="prefer", BAUKIT_GATE_ADMISSION="off")
        holder.communicate("\n")
        self.assertIn("rust-tests leaves this host: BAUKIT_GATE_REMOTE=prefer", output)
        self.assertIn("rust-tests runs here, no other host takes it", output)
        self.assertIn("rust-tests", self.ran())

    def wait_for_cores(self, hog):
        """rust-tests needs every core, and the hog step of another lane has some of them. The only
        host is taken when rust-tests starts."""
        slot = self.root / "slot"
        slot.mkdir()
        self.hosts_file("builder", slots=[str(slot)])
        text = STEPS.replace("android-boot", "hog hog install selected -\nandroid-boot", 1)
        text = text.replace("  *) count", f"  hog) {hog}; count uncounted x ;;\n  *) count")
        self.write("steps.sh", SlotReturnTests.GONE + text.replace("CHECKER", CHECKER))
        self.settings(step="[quality.min_cores]\nrust-tests = 4\n")
        self.commit()
        self.load(QUIET)
        return {
            "BAUKIT_GATE_REMOTE": "prefer",
            "BAUKIT_GATE_ADMISSION": "off",
            "BAUKIT_GATE_REMOTE_ASK_SECONDS": "0.2",
        }

    def test_a_step_that_waits_for_cores_leaves_when_a_host_gets_free(self):
        ran = self.root / "hosts/builder/ran"
        environment = self.wait_for_cores(
            "n=0; until grep -qs 'does not take' \"$BAUKIT_GATE_LOG_DIR/web.log\"; "
            "do n=$((n+1)); [ $n -lt 500 ] || exit 8; sleep 0.1; done; "
            f"rm -r {self.root}/slot; until grep -qs rust-tests {ran}; do n=$((n+1)); "
            "[ $n -lt 500 ] || exit 9; sleep 0.1; done"
        )
        output = self.passing_run(**environment)
        self.assertIn("rust-tests runs here, no other host takes it", output)
        self.assertIn("rust-tests passed on builder", output)
        self.assertNotIn("rust-tests", self.ran())
        self.assertFalse((self.root / "slot").exists())

    def test_a_step_that_got_its_cores_here_stays(self):
        environment = self.wait_for_cores("true")
        self.write("rust-tests.sh", f"rm -r {self.root}/slot; sleep 1; count checked 9 tests")
        self.commit()
        output = self.passing_run(**environment)
        self.assertNotIn("passed on builder", output)
        self.assertIn("rust-tests", self.ran())
        self.assertEqual(self.ran(self.root / "hosts/builder"), [])

    def test_a_step_finds_the_merge_base_with_origin_main_there(self):
        self.write("rust-tests.sh", "git merge-base HEAD origin/main; count checked 9 tests")
        self.commit()
        main = (self.repository / ".git/refs/heads/main").read_text().strip()
        self.git("update-ref", "refs/remotes/origin/main", main)
        self.write("change", "after main")
        self.commit()
        self.assertIn("rust-tests passed on builder", self.passing_run())
        self.assertIn(main, (self.repository / "logs/web.log").read_text())

    def test_prefer_plan_names_the_mode_and_contacts_no_host(self):
        output = self.passing_run(
            "--plan", BAUKIT_GATE_REMOTE="prefer", BAUKIT_GATE_ADMISSION="off"
        )
        self.assertIn(
            "remote: rust-tests try builder first (BAUKIT_GATE_REMOTE=prefer); "
            "--plan contacts no host",
            output,
        )
        self.assertEqual(self.connections(), [])

    def test_an_unknown_remote_switch_fails(self):
        code, output = self.run_gate("--plan", BAUKIT_GATE_REMOTE="always")
        self.assertEqual(code, 2, output)
        self.assertIn("BAUKIT_GATE_REMOTE must be auto, prefer or off; got 'always'", output)

    def test_it_is_off_without_the_table_or_the_host_file_or_with_the_switch(self):
        (self.root / "gate-hosts.toml").unlink()
        self.assertIn("remote: off (no host file at", self.passing_run("--no-cache"))
        self.hosts_file("builder")
        switched = self.passing_run("--no-cache", BAUKIT_GATE_REMOTE="off")
        self.assertIn("remote: off (BAUKIT_GATE_REMOTE=off)", switched)
        self.settings(table="")
        self.commit()
        self.assertNotIn("remote:", self.passing_run("--no-cache"))
        self.assertEqual(self.connections(), [])

    def test_an_uncommitted_change_stays_here(self):
        self.write("notes.txt", "new")
        output = self.passing_run()
        self.assertIn("remote: off (the tree has uncommitted or untracked files)", output)
        self.assertEqual(self.connections(), [])

    def test_the_plan_contacts_no_host(self):
        output = self.passing_run("--plan")
        self.assertIn("remote: rust-tests may run on builder; --plan contacts no host", output)
        self.assertEqual(self.connections(), [])

    def test_ssh_is_strict_and_carries_no_environment(self):
        self.settings(step='environment = ["SUITE_SIZE"]\n')
        self.commit()
        self.passing_run(SUITE_SIZE="small", UNLISTED="hidden", DOCKER_CONFIG="/secret")
        for line in self.connections():
            for option in ("BatchMode=yes", "StrictHostKeyChecking=yes", "ForwardAgent=no"):
                self.assertIn(option, line)
            self.assertNotIn("UNLISTED", line)
            self.assertNotIn("DOCKER_CONFIG", line)
        seen = (self.root / "hosts/builder/environment").read_text()
        self.assertIn("SUITE_SIZE=small\n", seen)
        self.assertIn("BAUKIT_GATE_STEPS=install rust-tests\n", seen)
        self.assertNotIn("hidden", seen)
        self.assertNotIn("DOCKER_CONFIG", seen)

    def test_an_affected_run_compares_with_the_same_base_there(self):
        self.git("tag", "compared")
        self.write("notes.txt", "new")
        self.commit()
        self.passing_run("--affected", "compared")
        base = subprocess.run(
            ["git", "rev-parse", "compared"],
            cwd=self.repository,
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        seen = (self.root / "hosts/builder/environment").read_text()
        self.assertIn(f"BAUKIT_GATE_BASE={base}", seen)

    def test_a_setting_the_host_would_not_get_keeps_the_step_here(self):
        output = self.passing_run(BAUKIT_EXTRA_CHECKS="1")
        self.assertIn("environment does not name BAUKIT_EXTRA_CHECKS", output)
        self.assertIn("rust-tests", self.ran())

    def test_the_build_dir_of_the_cli_here_does_not_keep_the_step_here(self):
        output = self.passing_run(BAUKIT_CLI_TARGET_DIR=str(self.root / "cli-target"))
        self.assertRegex(output, r"rust-tests passed on builder")
        seen = (self.root / "hosts/builder/environment").read_text()
        self.assertNotIn("BAUKIT_CLI_TARGET_DIR", seen)

    def test_an_emulator_setting_does_not_keep_other_steps_here(self):
        output = self.passing_run(BAUKIT_QA_ANDROID_EMULATORS="1")
        self.assertRegex(output, r"rust-tests passed on builder")
        seen = (self.root / "hosts/builder/environment").read_text()
        self.assertNotIn("BAUKIT_QA_ANDROID_EMULATORS", seen)

    def test_the_step_runs_in_a_limited_scope(self):
        self.settings(step="prepare = []\n")
        self.commit()
        self.passing_run()
        builder = self.root / "hosts/builder"
        self.assertEqual(self.ran(builder), ["rust-tests"])
        (scope,) = (builder / "units/log").read_text().splitlines()
        for argument in ("--user", "--scope", "--slice=agents.slice", "--property=MemoryMax=1G"):
            self.assertIn(argument, scope.split())
        self.assertEqual(list((builder / "units").glob("*.scope")), [])

    def test_the_step_runs_in_the_slice_of_the_host(self):
        self.hosts_file("builder", slice="compute.slice")
        self.passing_run()
        builder = self.root / "hosts/builder"
        for scope in (builder / "units/log").read_text().splitlines():
            self.assertIn("--slice=compute.slice", scope.split())
        self.assertIn("rust-tests", self.ran(builder))

    def test_a_failure_there_fails_the_step(self):
        (self.root / "hosts/builder/fail").touch()
        output = self.failing_run()
        self.assertIn("rust-tests failed on builder with exit 3", output)
        self.assertNotIn("rust-tests", self.ran())

    def test_a_scope_killed_for_memory_fails_the_step_whatever_its_exit_code(self):
        (self.root / "hosts/builder/units").mkdir()
        (self.root / "hosts/builder/units/result").write_text("oom-kill")
        self.assertIn("went over its memory limit on builder", self.failing_run())

    def test_the_step_runs_here_when_no_host_is_free(self):
        self.hosts_file("builder", lock=str(self.root / "shared.lock"))
        holder = subprocess.Popen(
            ["flock", str(self.root / "shared.lock"), "sh", "-c", "echo held; read -r _"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        self.assertEqual(holder.stdout.readline(), "held\n")
        output = self.passing_run()
        holder.communicate("\n")
        self.assertIn("rust-tests runs here, no other host takes it", output)
        self.assertIn("rust-tests", self.ran())

    def test_gates_whose_host_files_name_different_locks_do_not_share_the_checkout(self):
        builder = self.root / "hosts/builder"
        self.hosts_file("builder", lock=str(self.root / "shared.lock"))
        (builder / "hang").touch()
        first = self.start()
        until((builder / "pids").exists, "the step of the first gate started")
        (builder / "hang").unlink()
        self.hosts_file("builder")
        second_cache = str(self.root / "second-cache")
        output = self.passing_run("--log-dir", "logs/second", XDG_CACHE_HOME=second_cache)
        self.assertIn("rust-tests runs here, no other host takes it", output)
        log = (self.repository / "logs/second/web.log").read_text()
        self.assertIn("builder does not take rust-tests: another step runs there", log)
        self.assertEqual(self.ran(builder).count("rust-tests"), 1)
        first.send_signal(signal.SIGINT)
        first.communicate(timeout=WAIT_SECONDS)

    def test_a_lock_setting_that_names_the_default_lock_does_not_block_itself(self):
        self.hosts_file("builder", lock="~/.cache/baukit/gate-remote/host.lock")
        self.assertIn("rust-tests passed on builder", self.passing_run())

    def test_a_step_takes_a_free_slot_of_the_host_and_gives_it_back(self):
        slots = [self.root / "slots/slot-1", self.root / "slots/slot-2"]
        self.hosts_file("builder", slots=[str(slot) for slot in slots])
        slots[0].mkdir(parents=True)
        (slots[0] / "owner").write_text("another program\n")
        listing = f"cat {slots[1]}/owner\n"
        self.write("rust-tests.sh", TESTS + listing)
        self.commit()
        self.assertIn("rust-tests passed on builder", self.passing_run())
        self.assertIn("baukit gate: remote", (self.repository / "logs/web.log").read_text())
        self.assertEqual([slot.exists() for slot in slots], [True, False])

        slots[1].mkdir()
        output = self.passing_run("--no-cache")
        self.assertIn("rust-tests runs here, no other host takes it", output)
        log = (self.repository / "logs/web.log").read_text()
        self.assertIn("builder does not take rust-tests: all its slots are taken", log)
        self.assertEqual([slot.exists() for slot in slots], [True, True])

    def test_a_step_takes_the_slot_back_that_a_run_that_died_left(self):
        slot = self.root / "slot"
        slot.mkdir()
        kept = self.root / "hosts/builder/.cache/baukit/gate-remote"
        (slot / "owner").write_text(f"baukit gate: remote steps in {kept.resolve()}\nearlier\n")
        self.hosts_file("builder", slots=[str(slot)])
        self.assertIn("rust-tests passed on builder", self.passing_run())
        self.assertFalse(slot.exists())

    def test_a_slot_another_run_holds_is_taken_only_once_it_stayed_idle(self):
        slot = self.root / "slot"
        held = host_side.take_slot(slot, "gate in /root for run a", "gate in /root")
        self.assertTrue(held)
        self.assertTrue(host_side.take_slot(slot, "gate in /root for run a", "gate in /root"))
        self.assertFalse(host_side.take_slot(slot, "gate in /root for run b", "gate in /root"))
        self.assertFalse(host_side.take_slot(slot, "gate in /other for run b", "gate in /other"))
        idle = time.time() - host_side.SLOT_IDLE_SECONDS - 1
        os.utime(slot / "owner", (idle, idle))
        self.assertTrue(host_side.take_slot(slot, "gate in /root for run b", "gate in /root"))

    def test_a_git_dependency_goes_along_and_the_host_fetches_it_from_there(self):
        work = self.root / "dependency"
        work.mkdir()
        (work / "lib.rs").write_text("pub fn f() {}\n")
        for command in (["init", "-q"], ["add", "-A"], ["commit", "-qm", "dependency"]):
            subprocess.run(
                ["git", "-c", "user.name=a", "-c", "user.email=a@b", *command],
                cwd=work,
                check=True,
                capture_output=True,
            )
        commit = subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=work, check=True, capture_output=True, text=True
        ).stdout.strip()
        database = self.home / ".cargo/git/db/dependency-1"
        subprocess.run(["git", "clone", "-q", "--bare", str(work), str(database)], check=True)
        private, missing = "ssh://git@private.invalid/org/dependency.git", "f" * 40
        self.write(
            "Cargo.lock",
            f'source = "git+{private}?branch=main#{commit}"\n'
            f'source = "git+https://example.invalid/other#{missing}"\n',
        )
        fetch = f'git ls-remote {private} HEAD > "$HOME/fetched"\n'
        self.write(
            "rust-tests.sh",
            TESTS + fetch + 'echo "$CARGO_NET_GIT_FETCH_WITH_CLI" >> "$HOME/fetched"\n',
        )
        self.commit()
        output = self.passing_run()
        self.assertIn(f"remote: hosts fetch {missing[:12]} themselves", output)
        fetched = (self.root / "hosts/builder/fetched").read_text().split()
        self.assertEqual(fetched, [commit, "HEAD", "true"])

    def test_a_step_whose_checkout_moved_fails(self):
        self.write("rust-tests.sh", TESTS + "git checkout --quiet --detach HEAD^\n")
        self.commit()
        self.assertRegex(self.failing_run(), "builder failed: the checkout moved from")

    def test_the_step_runs_here_when_the_host_has_too_little_memory(self):
        self.settings(table="[gate.remote.rust-tests]\nmemory-gib = 1000000\n")
        self.commit()
        self.assertIn("rust-tests runs here, no other host takes it", self.passing_run())
        self.assertIn("rust-tests", self.ran())
        self.assertNotIn("rust-tests", self.ran(self.root / "hosts/builder"))

    def test_the_step_runs_here_when_it_would_use_the_reserve_of_the_host(self):
        self.hosts_file("builder", **{"reserve-gib": 1000000})
        self.assertIn("rust-tests runs here, no other host takes it", self.passing_run())
        log = (self.repository / "logs/web.log").read_text()
        self.assertIn("the step may take 1 GiB and 1000000 GiB must stay free", log)
        self.assertNotIn("rust-tests", self.ran(self.root / "hosts/builder"))

    def test_the_step_runs_here_when_the_host_has_too_little_disk(self):
        self.settings(floor_gb=1000000)
        self.commit()
        self.assertIn("rust-tests runs here, no other host takes it", self.passing_run())
        log = (self.repository / "logs/web.log").read_text()
        self.assertRegex(
            log,
            r"builder does not take rust-tests: \S+ has [\d.]+ GB free, below the 1000000 GB floor",
        )
        self.assertNotIn("rust-tests", self.ran(self.root / "hosts/builder"))

    def test_the_step_runs_here_when_the_host_lost_the_commit_since_the_start(self):
        checkouts = self.root / "hosts/builder/.cache/baukit/gate-remote"
        here = '[ ! -d "$HOME/../hosts" ] ||'
        self.write(
            "steps.sh",
            (self.repository / "steps.sh")
            .read_text()
            .replace(
                "*) count",
                f"install) {here} rm -rf {checkouts}/*/checkout; count uncounted x ;;\n  *) count",
            ),
        )
        self.commit()
        self.assertIn("rust-tests runs here, no other host takes it", self.passing_run())

    def test_an_unreachable_host_is_named_and_left_out(self):
        self.hosts_file("gone", "builder")
        output = self.passing_run()
        self.assertIn("remote: gone left out: ssh: connect to host gone", output)
        self.assertIn("rust-tests passed on builder", output)

    def test_a_host_with_another_node_or_corepack_than_the_pinned_one_is_left_out(self):
        self.write("mise.toml", '[tools]\n"npm:corepack" = "0.37.0"\nnode = "26.15.1"\n')
        self.commit()
        write_program(self.root / "bin/node", "print('v26.15.1')\n")
        write_program(self.root / "bin/corepack", "print('0.37.0')\n")
        tools = self.root / "hosts/builder/bin"
        for node, corepack, problem in (
            ("v24.19.0", "0.37.0", "node is v24.19.0, mise.toml pins 26.15.1"),
            ("v26.15.1", "0.34.0", "corepack is 0.34.0, mise.toml pins 0.37.0"),
        ):
            with self.subTest(problem):
                write_program(tools / "node", f"print({node!r})\n")
                write_program(tools / "corepack", f"print({corepack!r})\n")
                output = self.passing_run("--no-cache")
                self.assertIn(f"remote: builder left out: {problem}", output)
                self.assertNotIn("passed on builder", output)
        write_program(tools / "corepack", "print('0.37.0')\n")
        self.assertIn("rust-tests passed on builder", self.passing_run("--no-cache"))

    def test_android_steps_do_not_wait_for_a_step_that_runs_elsewhere(self):
        (self.root / "hosts/builder/hang").touch()
        gate = self.start()
        pids = self.root / "hosts/builder/pids"
        until(lambda: pids.exists() and "android-boot" in self.ran(), "android-boot started")
        gate.send_signal(signal.SIGINT)
        gate.communicate(timeout=WAIT_SECONDS)


class StopTests(RemoteGateCase):
    def running_gate(self, **environment):
        builder = self.root / "hosts/builder"
        (builder / "hang").touch()
        gate = self.start(**environment)

        def step_pids():
            file = builder / "pids"
            pids = list(map(int, file.read_text().split())) if file.exists() else []
            return pids if len(pids) == len(["step", "its child"]) else None

        return gate, until(step_pids, "the step started there")

    def assert_gone(self, pids):
        until(lambda: not any(map(alive, pids)), f"{pids} ended")
        builder = self.root / "hosts/builder"
        until(lambda: not list((builder / "units").glob("*.scope")), "the scope ended")

        def host_program_ended():
            listing = subprocess.run(
                ["ps", "-eo", "args"], stdout=subprocess.PIPE, text=True, check=True
            )
            return str(self.root) not in listing.stdout

        until(host_program_ended, "every program of the run ended")

    def test_an_interrupt_stops_the_step_there(self):
        gate, pids = self.running_gate()
        os.killpg(gate.pid, signal.SIGINT)
        output, _ = gate.communicate(timeout=WAIT_SECONDS)
        self.assertEqual(gate.returncode, 130, output)
        self.assert_gone(pids)

    def test_a_killed_gate_stops_the_step_there(self):
        gate, pids = self.running_gate()
        gate.kill()
        gate.wait()
        self.assert_gone(pids)

    def test_a_killed_gate_gives_the_slot_back(self):
        slot = self.root / "slot"
        self.hosts_file("builder", slots=[str(slot)])
        gate, pids = self.running_gate(BAUKIT_GATE_REMOTE_SILENCE_SECONDS="2")
        self.assertTrue(slot.exists())
        gate.kill()
        gate.wait()
        self.assert_gone(pids)
        self.assertFalse(slot.exists())

    def test_a_broken_connection_stops_the_step_there_and_fails_it_here(self):
        builder = self.root / "hosts/builder"
        (builder / "half-open").touch()
        gate, pids = self.running_gate(BAUKIT_GATE_REMOTE_SILENCE_SECONDS="2")
        (builder / "cut").touch()
        output, _ = gate.communicate(timeout=WAIT_SECONDS)
        self.assertEqual(gate.returncode, 1, output)
        self.assertIn("lost builder: ssh ended with exit 255", output)
        self.assertNotIn("rust-tests", self.ran())
        self.assert_gone(pids)


class SlotReturnTests(RemoteGateCase):
    """When a run gives a host's slot back."""

    GONE = 'until_gone() { n=0; while [ -e "$1" ]; do n=$((n+1)); [ $n -lt 500 ] || exit 9; sleep 0.1; done; }\n'

    def setUp(self):
        super().setUp()
        self.slot = self.root / "slot"
        self.hosts_file("builder", slots=[str(self.slot)])

    def later_steps(self, **steps):
        """Adds steps to the web lane, each with its shell commands."""
        after = ["rust-tests", *steps]
        listing = "".join(
            f"{name} web {before} selected -\n" for before, name in zip(after, steps, strict=False)
        )
        cases = "".join(f"  {name}) {body}; count uncounted x ;;\n" for name, body in steps.items())
        text = STEPS.replace("LIST\n  exit", f"{listing}LIST\n  exit", 1)
        text = text.replace("  *) count", f"{cases}  *) count")
        self.write("steps.sh", self.GONE + text.replace("CHECKER", CHECKER))

    def test_the_slot_is_free_while_local_steps_go_on(self):
        self.later_steps(later=f"until_gone {self.slot}")
        self.commit()
        output = self.passing_run()
        self.assertIn("rust-tests passed on builder", output)
        self.assertIn("later", self.ran())
        (self.root / "hosts/builder/fail").touch()
        self.failing_run("--no-cache")
        self.assertFalse(self.slot.exists())

    def test_the_run_keeps_its_slot_for_a_remote_step_that_still_waits(self):
        self.later_steps(
            between=f'sleep 1; cat {self.slot}/owner > "$HOME/held"',
            later="true",
            last=f"until_gone {self.slot}",
        )
        self.settings(step="[gate.remote.later]\nmemory-gib = 1\nprepare = []\n")
        self.commit()
        output = self.passing_run()
        self.assertIn("baukit gate: remote steps in ", (self.home / "held").read_text())
        self.assertIn("later passed on builder", output)
        self.assertIn("last", self.ran())

    def test_a_step_that_runs_here_after_all_does_not_keep_the_slot(self):
        self.later_steps(
            between=f"cat {self.slot}/owner; echo '{QUIET.strip()}' > {self.root}/proc/loadavg",
            later=f"until_gone {self.slot}",
        )
        self.settings(step="[gate.remote.later]\nmemory-gib = 1\nprepare = []\n")
        self.commit()
        self.passing_run()
        self.assertIn("later", self.ran())

    def test_a_host_that_is_done_with_its_shard_is_free_before_the_other_one(self):
        second = self.host("second")
        slots = {name: self.root / f"slot-{name}" for name in ("builder", "second")}
        (self.root / "gate-hosts.toml").write_text(
            "".join(
                f'[[host]]\nssh = "{name}"\nslots = ["{slot}"]\n' for name, slot in slots.items()
            )
        )
        (second / "second.sh").write_text(
            f"{self.GONE}until_gone {slots['builder']}\ncat {slots['second']}/owner\n{SECOND}"
        )
        self.settings(step="shards = 2\n")
        self.commit()
        self.assertIn("rust-tests passed on builder, second", self.passing_run())
        self.assertEqual([slot.exists() for slot in slots.values()], [False, False])

    def test_a_release_that_hangs_and_fails_holds_no_step_up(self):
        python = self.root / "hosts/builder/bin/python3"
        python.write_text(
            f'#!/bin/sh\ncase "$*" in *" release "*)\n  n=0\n'
            f"  while ! grep -q last {self.home}/ran; do\n"
            "    n=$((n+1)); [ $n -lt 500 ] || exit 9; sleep 0.1\n  done\n"
            f'  echo no release >&2; exit 1 ;;\nesac\nexec {sys.executable} "$@"\n'
        )
        self.later_steps(later="true", last="true")
        self.commit()
        output = self.passing_run()
        line = "gate: builder keeps the slot of this run: no release"
        self.assertIn(line, output)
        self.assertLess(output.index("later passed"), output.index(line))

    def test_a_slot_stays_while_a_host_may_still_run_the_step(self):
        logs = self.root / "decisions"
        host = remote.Host("builder", "builder", slots=("/slot",))
        steps = {name: remote.RemoteStep(name, 1) for name in ("first", "second")}
        returns = remote.SlotReturns(remote.Remote(steps, (host,)), logs)
        remote.claim_file(logs, "first").parent.mkdir(parents=True)
        remote.claim_file(logs, "first").write_text('["builder"]')
        for name in steps:
            returns.goes_to_a_host(name)
        started = []

        def return_unused():
            with unittest.mock.patch.object(returns, "give_back", started.append):
                returns.return_unused(lambda _: False)
                for thread in returns.returns.values():
                    thread.join()
            return started

        self.assertEqual(return_unused(), [], "no host reported the end of first")
        remote.ended_file(logs, "first").write_text('["builder"]')
        self.assertEqual(return_unused(), [], "second asks the hosts")
        remote.claim_file(logs, "second").write_text('["builder"]')
        self.assertEqual(return_unused(), [], "second runs there")
        remote.ended_file(logs, "second").write_text('["builder"]')
        self.assertEqual(return_unused(), ["builder"])
        self.assertEqual(return_unused(), ["builder"], "one return is enough")


class HostQuestionTests(unittest.TestCase):
    """Asks for a free host while a step waits, with a clock that only the pause moves."""

    def ask(self, answers, pauses):
        asked, news = [], []
        waits = iter(pauses)

        def pause(seconds):
            asked.append(seconds)
            return next(waits)

        question = remote.HostQuestion(
            lambda: answers.pop(0), lambda: news.append("free"), 60, pause=pause
        )
        question.ask_until_ended()
        return question.host_is_free(), asked, news

    def test_it_asks_again_each_time_until_a_host_is_free(self):
        self.assertEqual(
            self.ask([False, False, True], [False] * 3), (True, [60, 60, 60], ["free"])
        )

    def test_it_stops_when_the_step_starts_here(self):
        self.assertEqual(self.ask([False], [False, True]), (False, [60, 60], []))

    def test_a_step_that_leaves_later_gives_a_slot_back_that_was_returned_before(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        logs = Path(directory.name)
        steps = {name: remote.RemoteStep(name, 1) for name in ("first", "second")}
        host = remote.Host("builder", "builder", slots=("/slot",))
        returns = remote.SlotReturns(remote.Remote(steps, (host,)), logs)
        remote.claim_file(logs, "first").parent.mkdir(parents=True)
        for file in (remote.claim_file, remote.ended_file):
            file(logs, "first").write_text('["builder"]')
        returns.goes_to_a_host("first")
        returns.stays_here("second")
        given = []

        def return_unused():
            with unittest.mock.patch.object(returns, "give_back", given.append):
                returns.return_unused(lambda name: name == "second")
                for thread in returns.returns.values():
                    thread.join()
            return len(given)

        self.assertEqual(return_unused(), 1, "second waits for cores here")
        returns.goes_to_a_host("second")
        self.assertEqual(return_unused(), 1, "second asks the hosts")
        for file in (remote.claim_file, remote.ended_file):
            file(logs, "second").write_text('["builder"]')
        self.assertEqual(return_unused(), 2)


class SecondRunTests(RemoteGateCase):
    """What an earlier run left on the host."""

    def setUp(self):
        super().setUp()
        self.passing_run()
        self.builder = self.root / "hosts/builder"
        (self.checkout,) = self.builder.glob(".cache/baukit/gate-remote/*/checkout")

    def test_an_untracked_file_goes_and_an_ignored_one_stays(self):
        untracked, ignored = self.checkout / "leftover.txt", self.checkout / "logs/kept.txt"
        ignored.parent.mkdir(exist_ok=True)
        for file in (untracked, ignored):
            file.write_text("from an earlier run")
        self.passing_run("--no-cache")
        self.assertEqual((untracked.exists(), ignored.exists()), (False, True))

    def test_git_locks_of_a_checkout_that_died_do_not_fail_the_next_one(self):
        for name in ("index.lock", "HEAD.lock", "refs/remotes/origin/main.lock"):
            lock = self.checkout / ".git" / name
            lock.parent.mkdir(parents=True, exist_ok=True)
            lock.touch()
        self.assertIn("rust-tests passed on builder", self.passing_run("--no-cache"))

    def test_a_run_that_died_leaves_no_damaged_file_for_the_next_one(self):
        step = self.checkout / "rust-tests.sh"
        before = step.stat()
        step.write_text("#" * before.st_size)
        os.utime(step, ns=(before.st_atime_ns, before.st_mtime_ns))
        (self.checkout / ".git/index").write_bytes(b"")
        (self.checkout.parent / "unfinished").touch()
        output = self.passing_run("--no-cache")
        self.assertRegex(output, r"rust-tests passed on builder in \d+ s; checked 9")
        self.assertFalse((self.checkout.parent / "unfinished").exists())

    def test_the_containers_of_the_step_go(self):
        labels = {"com.docker.compose.project.working_dir": str(self.checkout)}
        left = {"service": {"Config": {"Labels": labels}, "Mounts": []}}
        containers = self.builder / "bin/containers.json"
        containers.write_text(json.dumps(left))
        self.passing_run("--no-cache")
        self.assertEqual(json.loads(containers.read_text()), {})

    def test_the_containers_of_a_run_that_died_go(self):
        now = int(time.time())
        ended = subprocess.Popen(["true"])
        ended.wait()
        labels = {
            "dev.baukit.test": "true",
            "dev.baukit.test.host": os.uname().nodename,
            "dev.baukit.test.pid-ns": os.readlink("/proc/self/ns/pid"),
            "dev.baukit.test.started-at": str(now - 50),
            "dev.baukit.test.pid": str(ended.pid),
        }
        containers = self.builder / "bin/containers.json"
        containers.write_text(json.dumps({"db": {"Config": {"Labels": labels}, "Mounts": []}}))
        claim = self.checkout.parent.parent / "other-product/containers-since"
        claim.parent.mkdir()
        claim.touch()
        os.utime(claim, (now - 100, now - 100))
        self.passing_run("--no-cache")
        self.assertEqual(json.loads(containers.read_text()), {})
        self.assertFalse(claim.exists())

    def test_a_cleanup_that_fails_is_named_and_tried_again(self):
        write_program(self.builder / "bin/docker", 'import sys\nsys.exit("daemon is gone")\n')
        claim = self.checkout.parent / "containers-since"
        claim.touch()
        os.utime(claim, (1000, 1000))
        self.passing_run("--no-cache")
        log = (self.repository / "logs/web.log").read_text()
        self.assertIn("containers may stay on this host: docker ps --all --quiet: daemon", log)
        self.assertEqual(claim.stat().st_mtime, 1000)

    def test_commits_and_programs_older_than_a_day_go(self):
        old_ref = f"{host_side.REF_ROOT}/1-old/head"
        git = ["git", "-C", str(self.checkout)]
        subprocess.run([*git, "update-ref", old_ref, "HEAD"], check=True)
        old_program = self.checkout.parent.parent / "programs/1-old"
        old_program.mkdir()
        self.passing_run("--no-cache")
        refs = subprocess.run([*git, "for-each-ref"], check=True, capture_output=True, text=True)
        self.assertNotIn(old_ref, refs.stdout)
        self.assertIn(host_side.REF_ROOT, refs.stdout)
        self.assertFalse(old_program.exists())


class TemporaryDirectoryTests(RemoteGateCase):
    UNIX_SOCKET_PATH_BYTES = 108
    CHROMIUM_SOCKET = ".org.chromium.Chromium.XXXXXX/SingletonSocket"

    def setUp(self):
        super().setUp()
        self.builder = self.root / "hosts/builder"
        self.kept = self.builder / ".cache/baukit/gate-remote"
        self.write(
            "rust-tests.sh",
            'echo "$TMPDIR" >> "$HOME/folders"\n'
            'ls -A "$TMPDIR" >> "$HOME/found"\n'
            'mkdir "$TMPDIR/build"\n'
            'echo built > "$TMPDIR/build/object"\n'
            '[ ! -f "$HOME/lock-files" ] || chmod 555 "$TMPDIR/build"\n' + TESTS,
        )
        self.commit()

    def unlock(self):
        for folder in self.kept.glob("**/build"):
            folder.chmod(0o755)

    def folder(self):
        return Path((self.builder / "folders").read_text().splitlines()[-1])

    def test_a_step_gets_a_folder_beside_the_checkout_that_is_empty_afterwards(self):
        self.passing_run()
        folder = self.folder()
        self.assertEqual(folder.parent, self.kept)
        self.assertEqual(list(folder.iterdir()), [])
        socket = f"/home/a-long-user-name/{folder.relative_to(self.builder)}/{self.CHROMIUM_SOCKET}"
        self.assertLess(len(socket), self.UNIX_SOCKET_PATH_BYTES)

    def test_a_failed_step_leaves_nothing(self):
        (self.builder / "fail").touch()
        self.failing_run()
        self.assertEqual(list(self.folder().iterdir()), [])

    def test_files_of_a_run_that_died_are_gone_before_the_next_step(self):
        left = self.kept / "tmp/from-a-run-that-died"
        left.mkdir(parents=True)
        self.passing_run()
        self.assertEqual((self.builder / "found").read_text(), "")
        self.assertFalse(left.exists())

    def test_files_the_gate_may_not_delete_are_named_and_out_of_the_way(self):
        self.addCleanup(self.unlock)
        (self.builder / "lock-files").touch()
        self.passing_run()
        self.passing_run("--no-cache")
        self.assertEqual((self.builder / "found").read_text(), "")
        self.assertEqual(list(self.folder().iterdir()), [])
        left = list(self.kept.glob(".removed-*"))
        self.assertEqual(len(left), 2)
        log = (self.repository / "logs/web.log").read_text()
        for folder in left:
            self.assertIn(f"delete {folder} on this host by hand", log)
        self.unlock()
        (self.builder / "lock-files").unlink()
        self.passing_run("--no-cache")
        self.assertEqual(list(self.kept.glob(".removed-*")), [])

    def test_the_folder_of_the_host_file_wins_and_keeps_its_files(self):
        own = self.builder / "own"
        own.mkdir()
        (own / "kept").touch()
        (self.root / "gate-hosts.toml").write_text(
            f'[[host]]\nssh = "builder"\nenvironment.TMPDIR = "{own}"\n'
        )
        self.passing_run()
        self.assertEqual(self.folder(), own)
        self.assertTrue((own / "kept").exists())


class RemoteCacheTests(RemoteGateCase):
    """Per-product warm target caches and shared host tool caches."""

    def read_env(self, home):
        lines = (home / "environment").read_text().splitlines()
        return dict(line.split("=", 1) for line in lines if "=" in line)

    def test_second_run_reuses_per_product_mutants_target_outside_checkout(self):
        builder = self.root / "hosts/builder"
        script = (
            TESTS
            + 'if [ -f "$BAUKIT_MUTANTS_TARGET_DIR/artifact" ]; then\n'
            + '  echo "cache=warm" >> "$HOME/cache-status"\n'
            + "else\n"
            + '  echo "cache=cold" >> "$HOME/cache-status"\n'
            + '  echo built > "$BAUKIT_MUTANTS_TARGET_DIR/artifact"\n'
            + "fi\n"
        )
        self.write("rust-tests.sh", script)
        self.commit()
        self.passing_run()
        env = self.read_env(builder)
        target = Path(env["BAUKIT_MUTANTS_TARGET_DIR"])
        (checkout,) = builder.glob(".cache/baukit/gate-remote/*/checkout")
        self.assertFalse(target.is_relative_to(checkout))
        self.assertEqual(target, checkout.parent / "caches/mutants-target")
        self.assertTrue((target / ".stamp").is_file())
        leftover = checkout / "leftover.txt"
        leftover.write_text("from run 1")
        self.passing_run("--no-cache")
        self.assertFalse(leftover.exists())
        self.assertTrue((target / "artifact").is_file())
        self.assertEqual(
            (builder / "cache-status").read_text().splitlines(), ["cache=cold", "cache=warm"]
        )

    def test_two_products_get_distinct_product_caches_and_share_tool_caches(self):
        builder = self.root / "hosts/builder"
        self.passing_run()
        first = self.read_env(builder)
        second_repo = self.root / "second-product"
        shutil.copytree(self.repository, second_repo, ignore=shutil.ignore_patterns(".git", "logs"))
        for args in (
            ("init", "-q", "-b", "main"),
            ("config", "user.email", "gate@example.invalid"),
            ("config", "user.name", "gate"),
            ("add", "-A"),
            ("commit", "-qm", "init"),
        ):
            subprocess.run(["git", *args], cwd=second_repo, check=True, capture_output=True)
        original = self.repository
        self.repository = second_repo
        try:
            self.passing_run("--no-cache")
        finally:
            self.repository = original
        second = self.read_env(builder)
        self.assertNotEqual(first["BAUKIT_MUTANTS_TARGET_DIR"], second["BAUKIT_MUTANTS_TARGET_DIR"])
        shared = builder / ".cache/baukit/gate-remote/shared-caches"
        for variable, subdir in (
            ("SCCACHE_DIR", "sccache"),
            ("CCACHE_DIR", "ccache"),
            ("BAUKIT_QA_GRADLE_BUILD_CACHE", "gradle-build-cache"),
        ):
            self.assertEqual(first[variable], str(shared / subdir))
            self.assertEqual(second[variable], str(shared / subdir))
            self.assertTrue((shared / subdir).is_dir())
        self.assertEqual(first["SCCACHE_CACHE_SIZE"], "10G")
        self.assertEqual(first["CCACHE_MAXSIZE"], "5G")

        (self.root / "gate-hosts.toml").write_text(
            '[[host]]\nssh = "builder"\n'
            'environment = { SCCACHE_DIR = "/custom/sccache", SCCACHE_CACHE_SIZE = "25G" }\n'
        )
        output = self.passing_run("--no-cache")
        self.assertIn("rust-tests passed on builder", output)
        overridden = self.read_env(builder)
        self.assertEqual(overridden["SCCACHE_DIR"], "/custom/sccache")
        self.assertEqual(overridden["SCCACHE_CACHE_SIZE"], "25G")

    def test_changing_cargo_lock_or_rustc_invalidates_the_stamped_mutants_target(self):
        builder = self.root / "hosts/builder"
        version_file = builder / "rustc-version"
        version_file.write_text("rustc 1.95.0 (first)\n")
        write_program(
            builder / "bin/rustc",
            f"from pathlib import Path\nprint(Path({str(version_file)!r}).read_text().strip())\n",
        )
        script = (
            TESTS
            + 'if [ -f "$BAUKIT_MUTANTS_TARGET_DIR/artifact" ]; then\n'
            + '  echo "warm" >> "$HOME/cache-events"\n'
            + "else\n"
            + '  echo "cold" >> "$HOME/cache-events"\n'
            + '  echo built > "$BAUKIT_MUTANTS_TARGET_DIR/artifact"\n'
            + "fi\n"
        )
        self.write("rust-tests.sh", script)
        self.write("Cargo.lock", 'version = 3\n[[package]]\nname = "a"\n')
        self.commit()
        self.passing_run()
        self.passing_run("--no-cache")
        self.write("Cargo.lock", 'version = 3\n[[package]]\nname = "b"\n')
        self.commit()
        self.passing_run("--no-cache")
        version_file.write_text("rustc 1.96.0 (second)\n")
        self.passing_run("--no-cache")
        self.assertEqual(
            (builder / "cache-events").read_text().splitlines(),
            ["cold", "warm", "cold", "cold"],
        )
        target = Path(self.read_env(builder)["BAUKIT_MUTANTS_TARGET_DIR"])
        self.assertIn("rustc 1.96.0 (second)", (target / ".stamp").read_text())


class CacheTests(RemoteGateCase):
    def test_a_pass_counts_while_the_host_keeps_its_tools(self):
        self.passing_run()
        again = self.passing_run()
        self.assertRegex(again, r"rust-tests cached \(passed at \w{7} on builder, ")
        self.host("builder", version="2.0")
        changed = self.passing_run()
        self.assertIn("rust-tests passed on builder", changed)

    def test_a_pass_there_that_checked_nothing_is_not_stored(self):
        self.write("rust-tests.sh", TESTS + 'touch "$BAUKIT_GATE_LOG_DIR/rust-tests.no-store"\n')
        self.commit()
        for _ in range(2):
            self.assertIn("rust-tests passed on builder", self.passing_run())

    def test_a_step_that_did_not_do_its_check_there_is_not_tested_here(self):
        self.write("rust-tests.sh", TESTS + "count untested no time left\n")
        self.commit()
        for _ in range(2):
            output = self.passing_run()
            self.assertIn("rust-tests not tested: no time left on builder", output)
            self.assertIn("NOT TESTED: rust-tests (no time left)", output.splitlines()[-1])

    def test_hosts_with_different_tools_leave_no_common_pass(self):
        self.host("second", version="2.0")
        self.hosts_file("builder", "second")
        self.settings(step="shards = 2\n")
        self.commit()
        output = self.passing_run()
        self.assertIn("rust-tests passed on builder, second", output)
        self.assertIn("rust-tests not stored, its hosts have different tool versions", output)
        self.assertIn("rust-tests passed on builder, second", self.passing_run())


class LastHostTests(RemoteGateCase):
    def test_a_step_goes_back_to_the_host_that_ran_it_last(self):
        second = self.host("second")
        self.hosts_file("second")
        self.passing_run("--no-cache")
        self.assertEqual(self.ran(second), ["install", "rust-tests"])
        self.hosts_file("builder", "second")
        output = self.passing_run("--no-cache")
        self.assertRegex(output, r"rust-tests passed on second in \d+ s")
        self.assertEqual(self.ran(self.root / "hosts/builder"), [])


class ShardTests(RemoteGateCase):
    def setUp(self):
        super().setUp()
        self.second = self.host("second")
        self.hosts_file("builder", "second")
        self.settings(step="shards = 2\n")
        self.commit()

    def test_the_shards_add_up_to_the_whole_step(self):
        output = self.passing_run()
        self.assertRegex(output, r"passed on builder, second in \d+ s; checked 9, skipped 0")
        log = (self.repository / "logs/web.log").read_text()
        self.assertRegex(log, r"\[builder 1/2\] tests in .*, shard 1/2")
        self.assertRegex(log, r"\[second 2/2\] tests in .*, shard 2/2")

    def test_one_free_host_runs_the_whole_step(self):
        shutil.rmtree(self.second)
        output = self.passing_run()
        self.assertRegex(output, r"rust-tests passed on builder in \d+ s; checked 9")

    def test_shards_that_miss_a_test_fail_the_step(self):
        (self.second / "second.sh").write_text("count checked 3 tests; count shard 3 of 9 tests\n")
        self.assertIn("the shards of rust-tests ran 8 of 9 tests", self.failing_run())

    def test_shards_that_list_different_tests_fail_the_step(self):
        (self.second / "second.sh").write_text("count checked 4 tests; count shard 4 of 8 tests\n")
        self.assertIn("the shards of rust-tests listed different tests", self.failing_run())

    def test_a_step_that_ignores_its_shard_fails(self):
        (self.second / "second.sh").write_text("count checked 9 tests\n")
        self.assertIn("rust-tests does not say how many tests its shard ran", self.failing_run())

    def test_a_lost_host_fails_the_step(self):
        (self.second / "half-open").touch()
        (self.second / "hang").touch()
        gate = self.start(BAUKIT_GATE_REMOTE_SILENCE_SECONDS="2")
        until((self.second / "pids").exists, "the second shard started")
        (self.second / "cut").touch()
        output, _ = gate.communicate(timeout=WAIT_SECONDS)
        self.assertEqual(gate.returncode, 1, output)
        self.assertIn("lost second", output)
        self.assertNotIn("rust-tests", self.ran())


class SettingsTests(unittest.TestCase):
    STEPS = {
        "install": (),
        "unit": ("install",),
        "images": (),
        "lint": (),
        "web-install": (),
        "web-build": ("web-install", "lint"),
        "playwright": ("web-build",),
        "webkit-repeats": ("playwright",),
    }

    def error(self, table):
        settings = {"gate": {"remote": table}}
        return remote.remote_error(settings, self.STEPS, ["lint"])

    def test_a_complete_table_is_accepted(self):
        unit = {"memory-gib": 8, "shards": 2, "prepare": ["install"], "environment": ["PORT"]}
        self.assertIsNone(self.error({"unit": unit}))
        self.assertIsNone(remote.remote_error({}, self.STEPS, ["lint"]))

    def test_a_wrong_table_is_refused(self):
        unit = {"memory-gib": 8}
        for table, message in (
            ([], "must be a table"),
            ({"unti": unit}, "unknown steps: unti"),
            ({"images": unit}, "this host needs itself: images"),
            ({"lint": unit}, "light steps, which never leave: lint"),
            ({"unit": {}}, "memory-gib must be a positive integer"),
            ({"unit": {**unit, "shards": 0}}, "shards must be a positive integer"),
            ({"unit": {**unit, "host": "a"}}, "unknown keys: host"),
            ({"unit": {**unit, "prepare": ["none"]}}, "prepare names unknown steps: none"),
            ({"unit": {**unit, "environment": ["a b"]}}, "list of variable names"),
            ({"unit": {**unit, "environment": ["NPM_TOKEN"]}}, "can't run on another host"),
            ({"unit": {**unit, "environment": ["DOCKER_HOST"]}}, "can't run on another host"),
        ):
            with self.subTest(table=table):
                self.assertIn(message, self.error(table) or "accepted")

    def test_a_secret_name_is_refused_and_a_plain_one_goes_along(self):
        secrets = [
            "NPM_TOKEN",
            "GH_AUTH",
            "OAUTH_CLIENT",
            "AUTH_HEADER",
            "HTTP_AUTHORIZATION",
            "S3_KEY",
            "KEY",
            "SIGNING_KEY_FILE",
            "KEYS_JSON",
            "OPENAI_APIKEY",
            "DB_PASSWORD",
            "REPORTS_DSN",
            "DATABASE_URL",
            "AWS_CREDENTIALS",
            "PRIVATE_PEM",
            "APP_SECRET",
        ]
        plain = [
            "BAUKIT_KEYCLOAK_URL",
            "KEYCLOAK_REALM",
            "KEYBOARD_LAYOUT",
            "MONKEY_SEED",
            "OIDC_AUTHORITY",
            "AUTHOR_NAME",
            "E2E_WEB_PORT",
        ]
        for name in secrets:
            with self.subTest(name=name):
                error = remote.environment_error("unit", {"environment": [name]})
                self.assertIn("can't run on another host", error or "accepted")
        for name in plain:
            with self.subTest(name=name):
                error = remote.environment_error("unit", {"environment": [name]})
                self.assertIsNone(error)

    def test_prepare_names_every_step_whose_files_the_step_reads(self):
        for step, prepare, missing in (
            ("playwright", [], "must run web-install, web-build before playwright"),
            ("webkit-repeats", ["web-install"], "must run web-build before webkit-repeats"),
            ("playwright", ["web-build"], "must run web-install before web-build"),
            ("playwright", ["web-build", "web-install"], "must run web-install before web-build"),
        ):
            with self.subTest(step=step, prepare=prepare):
                error = self.error({step: {"memory-gib": 8, "prepare": prepare}})
                self.assertIn(missing, error or "accepted")
        for table in ({}, {"prepare": ["web-install", "web-build"]}):
            with self.subTest(table=table):
                self.assertIsNone(self.error({"webkit-repeats": {"memory-gib": 8, **table}}))

    def test_playwright_image_belongs_to_a_host_not_a_step(self):
        error = self.error({"playwright": {"memory-gib": 8, "playwright-image": True}})
        self.assertIn("unknown keys: playwright-image", error or "accepted")


class WorkerTests(unittest.TestCase):
    def test_each_cargo_job_gets_its_share_of_the_memory_limit(self):
        workers = {"CARGO_BUILD_JOBS": None, "BAUKIT_GATE_WORKERS": None, "NEXTEST_TEST_THREADS": 6}
        for memory_gib, jobs in ((8, "5"), (1, "1"), (64, "8")):
            request = {"memory_gib": memory_gib, "worker_memory_mb": 1024, "workers": workers}
            with (
                self.subTest(memory_gib=memory_gib),
                unittest.mock.patch.object(host_side.os, "cpu_count", return_value=8),
            ):
                variables = host_side.worker_variables(request)
                self.assertEqual(variables["CARGO_BUILD_JOBS"], jobs)
                self.assertEqual(variables["BAUKIT_GATE_WORKERS"], str(min(8, memory_gib)))
                self.assertEqual(variables["NEXTEST_TEST_THREADS"], str(min(6, memory_gib)))

    def test_a_step_learns_its_memory_limit_in_bytes(self):
        request = {
            "repository": "repository",
            "host": {"path": [], "environment": {}},
            "memory_gib": 10,
            "worker_memory_mb": 1024,
            "workers": {},
            "environment": {},
        }
        environment = {"XDG_RUNTIME_DIR": "/run/user/1000"}
        with unittest.mock.patch.dict(os.environ, environment):
            step = host_side.StepRun(request, Path("/nowhere"), unittest.mock.Mock(), "unit")
        self.assertEqual(step.env["BAUKIT_GATE_MEMORY_BYTES"], str(10 << 30))

    def test_a_killed_build_has_only_the_rest_of_the_time_limit(self):
        request = {
            "repository": "repository",
            "host": {"path": [], "environment": {}, "slice": "agents.slice"},
            "memory_gib": 8,
            "worker_memory_mb": 1024,
            "workers": {"CARGO_BUILD_JOBS": 4},
            "environment": {},
        }
        limit = host_side.MAX_RUN_SECONDS
        for spent, jobs in ((0, 2), (limit - 60, 2), (limit, None)):
            with (
                self.subTest(spent=spent),
                unittest.mock.patch.dict(os.environ, {"XDG_RUNTIME_DIR": "/run/user/1000"}),
                unittest.mock.patch.object(host_side.os, "cpu_count", return_value=8),
                unittest.mock.patch.object(host_side.time, "monotonic") as clock,
            ):
                clock.return_value = 1000.0
                step = host_side.StepRun(request, Path("/nowhere"), unittest.mock.Mock(), "unit")
                self.assertIn(f"--property=RuntimeMaxSec={limit}", step.scope("mutants"))
                step.largest = "rustc"
                clock.return_value += spent
                self.assertEqual(step.fewer_jobs("mutants", "oom-kill"), jobs)
                rest = max(1, limit - spent)
                self.assertIn(f"--property=RuntimeMaxSec={rest}", step.scope("mutants"))

    def test_the_steps_worker_limit_caps_every_worker_variable_on_the_host(self):
        workers = {"CARGO_BUILD_JOBS": None, "BAUKIT_GATE_WORKERS": None, "E2E_WORKERS": 8}
        request = {"memory_gib": 64, "worker_memory_mb": 1024, "workers": workers, "max_workers": 3}
        with unittest.mock.patch.object(host_side.os, "cpu_count", return_value=16):
            variables = host_side.worker_variables(request)
        self.assertEqual(set(variables.values()), {"3"})

    def test_the_worker_limit_goes_from_baukit_toml_to_the_host_request(self):
        settings = {"gate": {"remote": {"rust-tests": {"memory-gib": 8, "workers": 3}}}}
        self.assertIsNone(remote.remote_error(settings, {"rust-tests": ()}, []))
        steps = remote.remote_steps(settings)
        gate = remote.GateFacts(("gate",), "baukit.toml", {"rust-tests": ()}, {}, 1024, {})
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "request.json"
            remote.write_request(remote.Remote(steps), gate, "rust-tests", {}, path)
            request = json.loads(path.read_text(encoding="utf-8"))
        self.assertEqual(request["host_request"]["max_workers"], 3)
        for workers in (0, "3", True):
            settings = {"gate": {"remote": {"rust-tests": {"memory-gib": 8, "workers": workers}}}}
            with self.subTest(workers=workers):
                error = remote.remote_error(settings, {"rust-tests": ()}, [])
                self.assertIn("workers must be a positive integer", error or "accepted")


class HostFileTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.repository = self.root / "repository"
        self.repository.mkdir()

    def read(self, text, path="hosts.toml"):
        (self.root / path).write_text(text)
        return remote.read_hosts(self.root / path, self.repository)

    def test_a_host_gets_its_defaults(self):
        (host,) = self.read('[[host]]\nssh = "gate@builder"\n')
        self.assertEqual((host.name, host.directory), ("gate@builder", remote.DEFAULT_DIRECTORY))
        self.assertEqual((host.slice, host.reserve_gib), ("agents.slice", 0))

    def test_a_host_names_its_slice_and_reserve(self):
        (host,) = self.read('[[host]]\nssh = "a"\nslice = "big-compute.slice"\nreserve-gib = 8\n')
        self.assertEqual((host.slice, host.reserve_gib), ("big-compute.slice", 8))

    def test_a_host_with_playwright_image_runs_playwright_in_the_image(self):
        (host,) = self.read('[[host]]\nssh = "a"\nplaywright-image = true\n')
        with unittest.mock.patch.dict(os.environ, {"XDG_RUNTIME_DIR": "/run/user/1"}):
            variables = host_side.environment(host.request(), self.repository)
            self.assertEqual(variables.get("BAUKIT_PLAYWRIGHT_IMAGE"), "1")
            (plain,) = self.read('[[host]]\nssh = "a"\n')
            self.assertNotIn(
                "BAUKIT_PLAYWRIGHT_IMAGE", host_side.environment(plain.request(), self.repository)
            )
        with self.assertRaisesRegex(
            remote.RemoteError, "playwright-image of a must be true or false"
        ):
            self.read('[[host]]\nssh = "a"\nplaywright-image = "yes"\n')

    def test_a_slice_that_is_no_plain_name_is_refused(self):
        for name in (
            "",
            "x",
            "x.scope",
            "-.slice",
            "a--b.slice",
            "../x.slice",
            "a b.slice",
            "a.slice\n",
        ):
            with (
                self.subTest(name=name),
                self.assertRaisesRegex(remote.RemoteError, "slice of a must be a plain name"),
            ):
                self.read(f'[[host]]\nssh = "a"\nslice = {json.dumps(name)}\n')

    def test_a_file_in_the_repository_is_refused(self):
        with self.assertRaisesRegex(remote.RemoteError, "lies in the repository"):
            self.read('[[host]]\nssh = "builder"\n', "repository/hosts.toml")

    def test_a_wrong_host_is_refused(self):
        for text, message in (
            ("", "lists no"),
            ('[[host]]\nssh = "-oProxyCommand=x"\n', "needs an ssh destination"),
            ('[[host]]\nssh = "a b"\n', "needs an ssh destination"),
            ('[[host]]\nssh = "a"\ndirectory = "../x"\n', "plain path below its home"),
            ('[[host]]\nssh = "a"\ndirectory = "x; y"\n', "plain path below its home"),
            ('[[host]]\nssh = "a"\nuser = "b"\n', "unknown keys: user"),
            ('[[host]]\nssh = "a"\nslots = "/tmp/slot"\n', "list of absolute paths"),
            ('[[host]]\nssh = "a"\nslots = ["slot"]\n', "list of absolute paths"),
            (
                '[[host]]\nssh = "a"\nenvironment = { BAUKIT_FUZZ_SECONDS = "1" }\n',
                "environment of a sets BAUKIT_FUZZ_SECONDS",
            ),
            ('[[host]]\nssh = "a"\nslice = 1\n', "slice of a must be a plain name"),
            ('[[host]]\nssh = "a"\nreserve-gib = -1\n', "reserve-gib of a must be"),
            ('[[host]]\nssh = "a"\nreserve-gib = 1.5\n', "reserve-gib of a must be"),
            ('[[host]]\nssh = "a"\nreserve-gib = false\n', "reserve-gib of a must be"),
            ('[[host]]\nssh = "a"\n[[host]]\nssh = "a"\n', "the same name"),
        ):
            with self.subTest(text=text), self.assertRaisesRegex(remote.RemoteError, message):
                self.read(text)


class ContainerTests(unittest.TestCase):
    def container(self, labels=None, source=None):
        mounts = [{"Type": "bind", "Source": source}] if source else []
        return {"Config": {"Labels": labels}, "Mounts": mounts}

    def test_only_containers_of_the_step_are_removed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            ended = subprocess.Popen(["true"])
            ended.wait()
            fixture = {
                "dev.baukit.test": "true",
                "dev.baukit.test.host": os.uname().nodename,
                "dev.baukit.test.pid-ns": os.readlink("/proc/self/ns/pid"),
                "dev.baukit.test.started-at": str(int(time.time()) + 5),
                "dev.baukit.test.pid": str(ended.pid),
            }
            compose = "com.docker.compose.project.working_dir"
            write_program(root / "docker", DOCKER)
            containers = {
                "abandoned-fixture": self.container(fixture),
                "compose-service": self.container({compose: f"{root}/checkout/deploy"}),
                "browser": self.container(None, f"{root}/checkout"),
                "live-fixture": self.container(
                    {**fixture, "dev.baukit.test.pid": str(os.getpid())}
                ),
                "older-fixture": self.container({**fixture, "dev.baukit.test.started-at": "1"}),
                "other-service": self.container({compose: "/srv/app"}, "/srv/data"),
                "database": self.container(),
            }
            (root / "containers.json").write_text(json.dumps(containers))
            step = host_side.Containers(root, {"PATH": f"{root}:{os.defpath}"})
            step.claim()
            step.remove()
            left = json.loads((root / "containers.json").read_text())
        self.assertEqual(set(left), {"live-fixture", "older-fixture", "other-service", "database"})


class DiskTests(unittest.TestCase):
    DAY = 86_400

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def directory(self, name, unused_days=None):
        (self.root / name / "checkout").mkdir(parents=True)
        if unused_days is not None:
            used = self.root / name / "last-used"
            used.touch()
            then = time.time() - unused_days * self.DAY
            os.utime(used, (then, then))

    def test_only_old_checkouts_of_the_gate_go_and_only_as_many_as_needed(self):
        self.directory("today", 0)
        self.directory("last-week", 7)
        self.directory("last-month", 30)
        self.directory("last-year", 365)
        self.directory("not-from-the-gate")

        def free(_):
            removed = {"last-year", "last-month"} - {path.name for path in self.root.iterdir()}
            return len(removed) * host_side.BYTES_PER_GB

        for floor, left in (
            (0, {"today", "last-week", "last-month", "last-year"}),
            (2, {"today", "last-week"}),
            (9, {"today"}),
        ):
            with (
                self.subTest(floor=floor),
                unittest.mock.patch.object(host_side, "free_bytes", free),
                contextlib.redirect_stdout(io.StringIO()),
            ):
                link = unittest.mock.Mock(lost=lambda: False)
                host_side.remove_unused_checkouts(self.root, floor, link)
                names = {path.name for path in self.root.iterdir()}
                self.assertEqual(names, {*left, "not-from-the-gate"})

    def test_a_docker_daemon_that_hangs_refuses_the_step(self):
        write_program(self.root / "docker", "import time\ntime.sleep(20)\n")
        env = {"PATH": f"{self.root}:{os.defpath}"}
        with unittest.mock.patch.object(host_side, "DOCKER_TIMEOUT_SECONDS", 0.5):
            reason = host_side.disk_shortage(self.root, 1, env, unittest.mock.Mock())
        self.assertEqual(reason, "docker does not answer")

    def test_disk_pressure_prunes_stale_product_and_shared_caches_while_keeping_active(self):
        self.directory("active", 10)
        self.directory("recent-other", 0)
        self.directory("old-other", 7)
        for name in ("active", "recent-other", "old-other"):
            artifact = self.root / name / "caches/mutants-target/artifact"
            artifact.parent.mkdir(parents=True)
            artifact.write_bytes(b"x" * 100)
        shared = self.root / "shared-caches"
        for name, size in (("sccache", 1000), ("ccache", 200)):
            blob = shared / name / "blob"
            blob.parent.mkdir(parents=True)
            blob.write_bytes(b"y" * size)

        def free(_):
            freed = 0
            if not (self.root / "old-other").exists():
                freed += 1
            if not (self.root / "recent-other/caches").exists():
                freed += 1
            if not (shared / "sccache").exists():
                freed += 1
            return freed * host_side.BYTES_PER_GB

        with (
            unittest.mock.patch.object(host_side, "free_bytes", free),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            link = unittest.mock.Mock(lost=lambda: False)
            host_side.remove_unused_checkouts(self.root, 3, link, active_repository="active")
        self.assertFalse((self.root / "old-other").exists())
        self.assertTrue((self.root / "recent-other/checkout").is_dir())
        self.assertFalse((self.root / "recent-other/caches").exists())
        self.assertFalse((shared / "sccache").exists())
        self.assertTrue((shared / "ccache").is_dir())
        self.assertTrue((self.root / "active/caches/mutants-target/artifact").is_file())

    def test_oversized_shared_cache_is_pruned(self):
        shared = self.root / "shared-caches"
        for name, size in (("sccache", 16), ("ccache", 16)):
            blob = shared / name / "blob"
            blob.parent.mkdir(parents=True)
            blob.write_bytes(b"z" * size)
        with contextlib.redirect_stdout(io.StringIO()):
            host_side.prune_oversized_shared_caches(
                self.root, limits_gb={"sccache": 0, "ccache": 1}
            )
        self.assertFalse((shared / "sccache").exists())
        self.assertTrue((shared / "ccache").is_dir())


class HangTests(unittest.TestCase):
    def test_a_docker_daemon_that_hangs_ends_the_cleanup(self):
        with (
            tempfile.TemporaryDirectory() as directory,
            unittest.mock.patch.object(host_side, "DOCKER_TIMEOUT_SECONDS", 0.5),
            contextlib.redirect_stdout(io.StringIO()) as output,
        ):
            root = Path(directory) / "product"
            write_program(root / "docker", "import time\ntime.sleep(20)\n")
            step = host_side.Containers(root, {"PATH": f"{root}:{os.defpath}"})
            step.claim()
            started = time.monotonic()
            step.remove()
            self.assertLess(time.monotonic() - started, 10)
            self.assertIn("docker ps --all --quiet: no answer within", output.getvalue())
            with self.assertRaisesRegex(RuntimeError, "docker does not answer"):
                host_side.remove_abandoned_containers(root.parent, step.docker.env)

    def test_a_host_that_hangs_after_the_step_fails_it(self):
        end = {"event": "end", "passed": True, "step": "unit", "exit": 0, "result": "success"}
        line = f"{host_side.EVENT_PREFIX}{json.dumps(end)}"
        hanging = f"import sys, time; print({line!r}, file=sys.stderr, flush=True); time.sleep(20)"
        with (
            unittest.mock.patch.object(remote, "END_TIMEOUT_SECONDS", 1),
            unittest.mock.patch.object(
                remote, "host_program", lambda *_: [sys.executable, "-c", hanging]
            ),
        ):
            started = time.monotonic()
            connection = remote.Connection(remote.Host("builder", "builder"), None, {})
            self.assertIn("lost builder", connection.failure() or "passed")
            self.assertLess(time.monotonic() - started, 10)
        for stream in (connection.process.stdout, connection.process.stderr):
            stream.close()


class LostGateTests(unittest.TestCase):
    """A gate that goes away before systemd knows the scope of the step."""

    def run_step(self, lost):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            write_program(root / "bin/systemd-run", SYSTEMD_RUN)
            write_program(root / "bin/systemctl", SYSTEMCTL)
            checkout = root / "repository/checkout"
            checkout.mkdir(parents=True)
            (checkout / "step.sh").write_text("touch $HOME/started; exec sleep 20\n")
            request = {
                "repository": "repository",
                "host": {"path": [], "environment": {}, "slice": "agents.slice"},
                "script": ["sh", "step.sh"],
                "memory_gib": 1,
                "worker_memory_mb": 1024,
                "workers": {},
                "environment": {},
            }
            listings = []

            def systemctl(*arguments):
                if arguments[0] == "list-units":
                    listings.append(arguments)
                    if len(listings) == 1:
                        return ""
                return real_systemctl(*arguments)

            real_systemctl = host_side.systemctl
            host = {
                "HOME": str(root),
                "PATH": f"{root}/bin:{os.environ['PATH']}",
                "XDG_RUNTIME_DIR": directory,
            }
            with (
                unittest.mock.patch.dict(os.environ, host),
                unittest.mock.patch.object(host_side, "systemctl", systemctl),
            ):
                link = unittest.mock.Mock(lost=lost)
                started = time.monotonic()
                outcome = host_side.StepRun(request, root, link, "unit").run_step("unit")
            return outcome, time.monotonic() - started, (root / "started").exists()

    def test_a_step_does_not_start_after_the_gate_went_away(self):
        outcome, _, started = self.run_step(lambda: True)
        self.assertEqual((outcome, started), ((None, "lost"), False))

    def test_a_scope_that_systemd_did_not_list_yet_is_stopped_later(self):
        answers = iter([False])
        outcome, seconds, _ = self.run_step(lambda: next(answers, True))
        self.assertEqual(outcome, (None, "lost"))
        self.assertLess(seconds, 10)


def user_manager_runs():
    if shutil.which("systemd-run") is None:
        return False
    probe = ["systemd-run", "--user", "--scope", "--quiet", "--property=MemoryMax=64M", "true"]
    return subprocess.run(probe, capture_output=True, check=False).returncode == 0


@unittest.skipUnless(user_manager_runs(), "no systemd user manager here")
class ScopeTests(unittest.TestCase):
    def run_script(self, body, stop=False):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            checkout = root / "repository/checkout"
            checkout.mkdir(parents=True)
            (checkout / "step.sh").write_text(body)
            host = {"path": [], "environment": {}, "slice": "agents.slice"}
            request = {
                "repository": "repository",
                "host": host,
                "script": ["sh", "step.sh"],
                "memory_gib": 0.0625,
                "worker_memory_mb": 1024,
                "workers": {},
                "environment": {"PIDS": str(root / "pids")},
            }

            class Link:
                def lost(self):
                    return stop and (root / "pids").exists()

            unit = f"baukit-gate-test-{os.getpid()}"
            self.addCleanup(host_side.stop_units, f"{unit}-*")
            result = host_side.StepRun(request, root, Link(), unit).run_step("unit")
            file = root / "pids"
            pids = list(map(int, file.read_text().split())) if file.exists() else []
            return result, pids

    def test_systemd_stops_a_step_over_its_memory_limit(self):
        hog = f"{sys.executable} -c 'bytearray(300 << 20)' || true\n"
        (_, result), _ = self.run_script(hog)
        self.assertEqual(result, "oom-kill")

    def test_nothing_of_a_step_outlives_it(self):
        background = "setsid sleep 600 & echo $! > $PIDS\n"
        outcome, pids = self.run_script(background)
        self.assertEqual(outcome, (0, "success"))
        self.assertFalse(any(map(alive, pids)))

    def test_a_lost_gate_stops_a_step_that_ignores_the_signal(self):
        stubborn = textwrap.dedent("""\
            trap '' HUP INT
            setsid sleep 600 &
            echo $! $$ > $PIDS
            wait
        """)
        outcome, pids = self.run_script(stubborn, stop=True)
        self.assertEqual(outcome, (None, "lost"))
        self.assertFalse(any(map(alive, pids)))


if __name__ == "__main__":
    unittest.main()
