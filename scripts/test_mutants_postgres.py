"""The mutation steps run Docker-gated tests against one PostgreSQL server and remove it after."""

from __future__ import annotations

import contextlib
import copy
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Self

from process_runner import run_process, start_process

SCRIPTS = Path(__file__).resolve().parent
COPIED = (
    "mutants.py",
    "mutant-survivors.py",
    "proof_headers.py",
    "process_runner.py",
    "shared-server.sh",
    "nextest-postgres.sh",
    "nextest-redis.sh",
    "nextest-keycloak.sh",
    "pull-test-images.sh",
    "own-session.sh",
    "docker-retry.sh",
    "step_count.py",
    "stryker_results.py",
    "rust-test-features.py",
)
HELPERS = ("caught_mutants.py", "mutants_build.py", "mutants_progress.py", "shared_postgres.py")
PORT = 54321
WAIT_SECONDS = 20
GATE_SCRIPTS = SCRIPTS.parent / "templates/common/__strict__/scripts"
END_PROCESS_TREE = """
import sys
from pathlib import Path

gate_scripts = Path(sys.argv[1])
sys.path[:0] = [str(gate_scripts), str(gate_scripts.parents[1] / "scripts")]
import gate_processes

gate_processes.end_process_trees([int(sys.argv[2])], 15)
"""
ON_A_TEST_CLOCK = """
import os, runpy, select, subprocess, sys, time
from pathlib import Path
from threading import local

POLL_SECONDS = 0.05
AFTER_EVERY_BUDGET = 1e6


class Clock(local):
    '''Stands still until a fake ends the budget, or runs when the test asks for it.

    The file `clock` sets it.

    A wait starts at the time its thread read last.
    '''

    last_read = 0.0

    def monotonic(self):
        shown = real_monotonic() - started if clock_runs.exists() else 0.0
        if clock_shows.exists():
            shown = float(clock_shows.read_text())
        self.last_read = AFTER_EVERY_BUDGET if budget_end.exists() else shown
        return self.last_read


clock = Clock()
budget_end = Path(os.environ["FAKE_STATE"], "budget-end")
clock_runs = Path(os.environ["FAKE_STATE"], "clock-runs")
clock_shows = Path(os.environ["FAKE_STATE"], "clock")
real_monotonic = time.monotonic
started = real_monotonic()
real_select = select.select


def select_on_the_clock(readers, writers, errors, timeout=None):
    ends = None if timeout is None else clock.last_read + timeout
    while not (ready := real_select(readers, [], [], POLL_SECONDS)[0]):
        if ends is not None and clock.monotonic() >= ends:
            break
    return ready, [], []


time.monotonic = clock.monotonic
select.select = select_on_the_clock
sys.path.insert(0, "scripts")
runpy.run_path("scripts/mutants.py", run_name="__main__")
"""
FAKE_DOCKER = f"""#!/bin/sh
cd "$FAKE_STATE"
case $1 in
  run)
    echo run >> docker-calls
    if [ -f start-fails ]; then exit 1; fi
    while [ "$1" != --name ]; do shift; done
    touch "server-$2"
    echo "$2" >> names
    echo id ;;
  exec)
    if [ -f never-ready ]; then
      touch budget-end
      exit 1
    fi ;;
  port) echo 127.0.0.1:{PORT} ;;
  image) [ ! -f missing-images ] ;;
  pull)
    echo "pull $3" >> docker-calls
    if [ -f bad-gateway ]; then
      rm bad-gateway
      echo "unexpected status from GET request to https://auth.docker.io/token: 502 Bad Gateway" >&2
      exit 1
    fi
    rm missing-images ;;
  ps) if [ -f leftovers.json ]; then echo ids; fi ;;
  inspect) cat leftovers.json ;;
  rm)
    if [ -f slow-removal ]; then sleep 1; fi
    for container in "$@"; do :; done
    echo "rm $container" >> docker-calls
    rm -f "server-$container" ;;
esac
"""
SIGNAL_AT = """#!/bin/sh
cd "$FAKE_STATE"
echo command >> commands
number=$(wc -l < commands)
for at in $STOP_AT; do
  if [ "$number" -eq "$at" ]; then kill -TERM "$PPID"; exit; fi
done
"""
FAKE_CARGO = """#!INTERPRETER
import json, os, re, signal, sys, time
from pathlib import Path

status = 0
SECONDS = {"store": 1, "api": 3}
arguments = sys.argv[1:]
state = Path(os.environ["FAKE_STATE"])
workspace = Path.cwd().name
listed = json.loads((state / "mutants.json").read_text())[workspace]
if arguments[0] == "metadata":
    features = {"default": [], "postgres": [], "trace-validation": []}
    packages = [{"name": name, "features": features} for name in ("store", "api")]
    print(json.dumps({"packages": packages}))
    sys.exit(0)
if "--list" in arguments:
    print(json.dumps(listed))
    sys.exit(0)
if "--no-run" in arguments and "build.log" in os.readlink("/proc/self/fd/1"):
    chosen = [os.environ.get(name) for name in ("RUSTC_WRAPPER", "CARGO_INCREMENTAL")]
    (state / "wrapper").write_text(json.dumps(chosen))
    with (state / "first-builds").open("a") as builds:
        builds.write(" ".join(arguments) + "\\n")
    if (state / "first-build-hangs").exists():
        (state / "budget-end").touch()
        time.sleep(600)
    sys.exit((state / "first-build-fails").exists())
if arguments[0] == "nextest":
    # The unmutated tests: `fails-without-a-mutant` names those that fail alone, `failing-turn`
    # the run they fail in, and `fails-next-to-others` those that fail in the run of every test.
    # Like nextest, only the last run sets the exit status.
    def words(name):
        return (state / name).read_text().split() if (state / name).exists() else []

    alone = "--stress-count" in arguments
    turns = int(arguments[arguments.index("--stress-count") + 1]) if alone else 1
    named = re.findall(r"binary_id\\(=(\\S+)\\) & test\\(=(\\S+)\\)", " ".join(arguments))
    if alone:
        staged = state / f"staged-{os.getpid()}"
        staged.write_text(json.dumps(named))
        staged.replace(state / f"named-{os.getpid()}")
    with (state / "unmutated").open("a") as runs:
        url = os.environ.get("BAUKIT_TEST_POSTGRES_SERVER_URL")
        tests = [test for _, test in named] if alone else "all"
        runs.write(json.dumps({"tests": tests, "url": url, "runs": turns}) + "\\n")
    if (state / "unmutated-hangs").exists():
        time.sleep(600)
    if (state / "unmutated-ignores-the-stop").exists():
        signal.signal(signal.SIGTERM, lambda *_: (state / "was-stopped").touch())
        (state / "ignores-the-stop").write_text(str(os.getpid()))
        while True:
            time.sleep(600)
    if (state / "unmutated-builds").exists():
        signal.signal(signal.SIGINT, signal.SIG_DFL)
        os.system('echo $$ > "$FAKE_STATE/compiler"; trap "" INT; exec sleep 600')
    if (state / "unmutated-build-fails").exists():
        sys.exit(101)
    unstable = words("fails-without-a-mutant" if alone else "fails-next-to-others")
    calls = [] if alone else [json.loads(call.read_text()) for call in state.glob("named-*")]
    tests_run = named if alone else sorted({tuple(test) for call in calls for test in call})
    failing_turn = int((words("failing-turn") or [turns])[0]) if alone else 1
    for turn in range(1, turns + 1):
        for binary, test in tests_run:
            word = "FAIL" if test in unstable and turn == failing_turn else "PASS"
            print(f"{word:>12} [   0.010s] [{turn}/{turns}] (1/1) {binary} {test}")
            if word == "FAIL" and turn == turns:
                status = 100
    for seconds in words("seconds-of-the-runs"):
        print(f"     Summary [   {seconds}s] {turns}/{turns} stress run iterations: {turns} passed")
    sys.exit(status)
own, _, for_tests = " ".join(arguments).partition(" -- ")
package = arguments[arguments.index("--package") + 1] if "--package" in own else None
if package is None and "--workspace" not in for_tests:
    sys.exit("only the tests of the mutated packages set the timeout")
if package is None and "--features" in own:
    sys.exit("the selected package does not contain these features")
if counts := os.environ.get("BAUKIT_GATE_COUNTS"):
    with open(counts, "a") as output:
        output.write("checked 100 tests of a gate script\\n")
run = {
    "package": package,
    "features": arguments[arguments.index("--features") + 1].split(","),
    "url": os.environ.get("BAUKIT_TEST_POSTGRES_SERVER_URL"),
    "keycloak": [value for name, value in sorted(os.environ.items()) if "TEST_KEYCLOAK" in name],
    "servers": len(list(state.glob("server-*"))),
}
tasks = "none"
if "--jobserver-tasks" in arguments:
    tasks = arguments[arguments.index("--jobserver-tasks") + 1]
(state / "jobserver-tasks").write_text(tasks)
with (state / "runs").open("a") as runs:
    runs.write(json.dumps(run) + "\\n")
Path(os.environ["CARGO_TARGET_DIR"], "debug").mkdir(parents=True, exist_ok=True)
checkout = Path.cwd().parents[5]
builds = {path.parts[-4] for path in checkout.glob("*/target/mutants/shard-*")}
builds |= {path.parts[-3] for path in checkout.glob("*/target/debug")}
with (state / "builds").open("a") as found:
    found.write(" ".join(sorted(builds)) + "\\n")


def set_clock(name):
    staged = state / "clock.staged"
    staged.write_text((state / name).read_text())
    staged.replace(state / "clock")


def wait_for_the_stop():
    parent = os.getppid()
    while os.getppid() == parent:
        time.sleep(0.1)
    sys.exit(1)


if (state / f"clock-in-the-unmutated-tests-of-{package}").exists():
    set_clock(f"clock-in-the-unmutated-tests-of-{package}")
    wait_for_the_stop()
uses_up_the_budget = (state / f"uses-up-the-budget-{package or 'workspace'}").exists()
if uses_up_the_budget:
    (state / "budget-end").touch()
if uses_up_the_budget or (state / "hangs").exists():
    wait_for_the_stop()
if (state / f"fails-{package}").exists():
    sys.exit(4)
part, parts = 0, 1
if "--shard" in arguments:
    part, parts = map(int, arguments[arguments.index("--shard") + 1].split("/"))
names = [value for flag, value in zip(arguments, arguments[1:]) if flag == "--re"]
traced = f"{package}/trace-validation" in run["features"]
summaries = state / ("traced.json" if traced else "untraced.json")
if package is None and (state / "workspace.json").exists():
    summaries = state / "workspace.json"
summary = json.loads(summaries.read_text()) if summaries.exists() else {}
selected = [mutant for mutant in listed if package in (None, mutant["package"])][part::parts]
if names:
    selected = [mutant for mutant in selected if any(re.search(n, mutant["name"]) for n in names)]
with (state / "tested").open("a") as tested:
    tested.writelines(f"{mutant['name']}\\n" for mutant in selected)
output = Path(arguments[arguments.index("--output") + 1], "mutants.out")
output.mkdir(parents=True)


def caught_by(mutant):
    path = state / "caught-by.json"
    named = json.loads(path.read_text()) if path.exists() else {}
    return named.get(mutant["name"], [f"catches_{mutant['package']}"])


def log_of(number, mutant):
    failed = "".join(
        f"{'FAIL':>12} [   0.010s] (1/9) {mutant['package']} {test}\\n"
        for test in caught_by(mutant)
    )
    if (state / "settings-hide-the-tests").exists():
        failed = failed if os.environ.get("NEXTEST_STATUS_LEVEL") == "pass" else ""
    disk = (state / "disk-full").read_text() if (state / "disk-full").exists() else ""
    (output / f"{number}.log").write_text(failed + disk)
    return f"{number}.log"


tests = ["cargo", "nextest", "run"]
exits = json.loads((state / "exits.json").read_text()) if (state / "exits.json").exists() else {}


def exit_of(mutant):
    builds = summary.get(mutant["name"]) != "Unviable"
    return exits.get(mutant["name"], 100 if builds and caught_by(mutant) else 101)


passed = "        PASS [   0.010s] (1/1) store ok\\n"
without_tests = (state / "baseline-runs-no-test").exists()
(output / "baseline.log").write_text("" if without_tests else passed)
baseline_seconds = (
    float((state / "baseline-seconds").read_text())
    if (state / "baseline-seconds").exists()
    else 0
)
baseline = {"scenario": "Baseline", "summary": "Success", "log_path": "baseline.log"}
if baseline_seconds:
    baseline["phase_results"] = [{"duration": baseline_seconds}]
outcomes = [baseline]
outcomes += [
    {
        "scenario": {"Mutant": mutant},
        "summary": summary.get(mutant["name"], "CaughtMutant"),
        "log_path": log_of(number, mutant),
        "phase_results": [
            {
                "duration": SECONDS[mutant["package"]],
                "process_status": {"Failure": exit_of(mutant)},
                "argv": tests,
            }
        ],
    }
    for number, mutant in enumerate(selected)
]
if (state / f"clock-after-the-unmutated-tests-of-{package}").exists():
    set_clock(f"clock-after-the-unmutated-tests-of-{package}")
if (state / f"hangs-in-the-second-mutant-of-{package}").exists():
    (output / "outcomes.json").write_text(json.dumps({"outcomes": outcomes[:2]}))
    wait_for_the_stop()
(output / "outcomes.json").write_text(json.dumps({"outcomes": outcomes}))
"""


def mutant(package: str, number: int = 1) -> dict:
    return {
        "name": f"src/{package}.rs:{number}:1: replace {package} with ()",
        "file": f"src/{package}.rs",
        "package": package,
        "span": {"start": {"line": number}},
    }


class MutationRun(unittest.TestCase):
    """A small repository, and fakes of cargo and docker that record what they were asked.

    A shell starts a background job with SIGINT ignored, and every child inherits that. The steps
    here must be interruptible, whichever way the tests were started.
    """

    def setUp(self) -> None:
        self.addCleanup(signal.signal, signal.SIGINT, signal.getsignal(signal.SIGINT))
        signal.signal(signal.SIGINT, signal.default_int_handler)
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name) / "repository"
        self.state = Path(directory.name) / "state"
        self.state.mkdir()
        self.write(
            "scripts/ci-gate.toml", "[quality.mutants_budget_seconds]\nfirst_run = 60\nlater = 60\n"
        )
        for name in COPIED:
            shutil.copy(SCRIPTS / name, self.root / "scripts" / name)
        for name in HELPERS:
            module = f"templates/backend/scripts/{name}"
            self.write(module, (SCRIPTS.parent / module).read_text())
        self.write(".gitignore", "target/\n.ci-gate/\n__pycache__/\n")
        self.write("cli/Cargo.toml", "[workspace]\n")
        for package in ("store", "api"):
            self.write(f"rust/src/{package}.rs", "fn f() {}\n")
        self.list_mutants(rust=[mutant("store"), mutant("api")])
        self.on_a_test_clock = Path(directory.name) / "on_a_test_clock.py"
        self.on_a_test_clock.write_text(ON_A_TEST_CLOCK)
        programs = Path(directory.name) / "bin"
        programs.mkdir()
        for name, text in (
            ("docker", FAKE_DOCKER),
            ("curl", "#!/bin/sh\n"),
            ("cargo", FAKE_CARGO.replace("INTERPRETER", sys.executable)),
            ("rustc", "#!/bin/sh\necho rustc 1\n"),
        ):
            (programs / name).write_text(text)
            (programs / name).chmod(0o755)
        self.shared = Path(directory.name) / "cache/baukit/mutants/baukit"
        self.environment = {
            **os.environ,
            "PATH": f"{programs}{os.pathsep}{os.environ['PATH']}",
            "FAKE_STATE": str(self.state),
            "PYTHONDONTWRITEBYTECODE": "1",
            "XDG_CACHE_HOME": str(Path(directory.name) / "cache"),
        }
        identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"]
        for command in (["init", "-q"], ["add", "-A"], [*identity, "commit", "-qm", "a"]):
            run_process(["git", *command], cwd=self.root, check=True)

    def copy(self, name: str) -> Self:
        """The same run on a copy of the repository, with a state and a cache of its own."""
        directory = self.root.parent / name
        run = copy.copy(self)
        run.root, run.state = directory / "repository", directory / "state"
        shutil.copytree(self.root, run.root)
        shutil.copytree(self.state, run.state)
        run.environment = {
            **self.environment,
            "FAKE_STATE": str(run.state),
            "XDG_CACHE_HOME": str(directory / "cache"),
        }
        return run

    def write(self, name: str, text: str) -> None:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def list_mutants(self, rust: list[dict]) -> None:
        (self.state / "mutants.json").write_text(json.dumps({"rust": rust, "cli": []}))

    @contextlib.contextmanager
    def start(self, *arguments: str, **options) -> Iterator[subprocess.Popen]:
        """The running step. A check that fails kills it, so the exit does not wait for its end."""
        (self.state / "budget-end").unlink(missing_ok=True)
        with start_process(
            [sys.executable, str(self.on_a_test_clock), *arguments],
            cwd=self.root,
            env=self.environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            **options,
        ) as process:
            try:
                yield process
            except BaseException:
                process.kill()
                raise

    def step(self, *arguments: str) -> tuple[int, str]:
        with self.start(*(arguments or ("rust-diff", "--base", "HEAD"))) as process:
            output, _ = process.communicate(timeout=60)
        return process.returncode, output

    def runs(self) -> list[dict]:
        path = self.state / "runs"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def use_up_the_budget_in(self, package: str) -> None:
        (self.state / f"uses-up-the-budget-{package}").touch()

    def docker_calls(self) -> list[str]:
        path = self.state / "docker-calls"
        return path.read_text().split("\n")[:-1] if path.exists() else []

    def wait_for(self, condition) -> None:
        gives_up = time.monotonic() + WAIT_SECONDS
        while not condition():
            self.assertLess(time.monotonic(), gives_up, "condition not met in time")
            time.sleep(0.05)

    def servers(self) -> list[Path]:
        return list(self.state.glob("server-*"))


class ServerHolderTest(MutationRun):
    """The shell traces each command it runs, and the trace prompt sends the signals.

    So every signal arrives at a known command, on a loaded host too.
    """

    def stop_at(self, kind: str, *commands: int) -> tuple[int, int]:
        """The commands traced and the servers left, with SIGTERM at the named commands."""
        for path in self.state.iterdir():
            path.unlink()
        environment = {
            **self.environment,
            "PS4": "$(signal_at)",
            "STOP_AT": " ".join(map(str, commands)),
        }
        run_process(
            ["sh", "-x", "scripts/shared-server.sh", kind, "one"],
            cwd=self.root,
            env=environment,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=WAIT_SECONDS,
        )
        return len((self.state / "commands").read_text().split()), len(self.servers())

    def test_a_signal_at_any_command_leaves_no_server(self) -> None:
        program = Path(self.environment["PATH"].split(os.pathsep)[0], "signal_at")
        program.write_text(SIGNAL_AT)
        program.chmod(0o755)
        kinds = ("postgres", "keycloak")
        with ThreadPoolExecutor() as pool:
            left = pool.map(lambda kind: self.copy(kind).stops_that_leave_a_server(kind), kinds)
            self.assertEqual(dict(zip(kinds, left, strict=True)), {kind: [] for kind in kinds})

    def stops_that_leave_a_server(self, kind: str) -> list[tuple[int, int]]:
        count, _ = self.stop_at(kind)
        self.assertEqual(self.docker_calls(), ["run", "rm one"])
        stops = [(at, second) for at in range(1, count + 1) for second in range(at, at + 4)]
        return [stop for stop in stops if self.stop_at(kind, *stop)[1]]


class SharedServerTest(MutationRun):
    def test_a_gate_script_that_the_tests_run_does_not_count_for_the_step(self) -> None:
        counts = self.state / "counts"
        self.environment["BAUKIT_GATE_COUNTS"] = str(counts)
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("checked 2 mutants\n", counts.read_text())
        self.assertNotIn("gate script", counts.read_text())

    def assert_one_server_for_every_package(self) -> None:
        url = f"postgres://postgres:postgres@127.0.0.1:{PORT}/postgres"
        self.assertEqual(
            sorted(self.runs(), key=lambda run: run["package"]),
            [
                {
                    "package": name,
                    "features": features,
                    "url": url,
                    "keycloak": [],
                    "servers": 1,
                }
                for name, features in (
                    ("api", ["api/default", "api/postgres"]),
                    ("store", ["store/default", "store/postgres"]),
                )
            ],
        )
        self.assertEqual(self.docker_calls().count("run"), 1)
        self.assertEqual(self.servers(), [])

    def test_an_image_the_tests_start_is_pulled_before_them_also_after_a_bad_gateway(self) -> None:
        settings = self.root / "scripts/nextest-redis.sh"
        text = settings.read_text()
        settings.write_text(text.replace("baukit-ratelimit", "store"))
        (self.state / "missing-images").touch()
        (self.state / "bad-gateway").touch()
        self.environment["DOCKER_RETRY_DELAY_SECONDS"] = "0"
        status, output = self.step()
        self.assertEqual((status, len(self.runs())), (0, 2), output)
        pulls = [call for call in self.docker_calls() if call.startswith("pull ")]
        self.assertEqual(len(pulls), 2, output)
        self.assertRegex(pulls[0], r"^pull redis:\S+@sha256:")
        self.assertEqual(pulls[1], pulls[0])
        self.assertFalse((self.state / "missing-images").exists())

    def test_the_tests_of_every_package_that_starts_keycloak_share_one(self) -> None:
        settings = self.root / "scripts/nextest-keycloak.sh"
        settings.write_text(settings.read_text().replace("baukit-erasure", "store"))
        status, output = self.step()
        self.assertEqual(status, 0, output)
        found = {run["package"]: (run["keycloak"], run["servers"]) for run in self.runs()}
        server = ["baukit-test-admin", "admin", f"http://127.0.0.1:{PORT}"]
        self.assertEqual(found["store"], (server, 2))
        self.assertEqual(found["api"][0], [])
        self.assertEqual(self.servers(), [])

    def test_the_budgeted_diff_shares_one_server_and_removes_it(self) -> None:
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertIn("tested 2 in", output)
        self.assert_one_server_for_every_package()

    def test_two_runs_never_share_the_name_of_a_server(self) -> None:
        for _ in range(2):
            self.step()
        names = (self.state / "names").read_text().split()
        for name in names:
            self.assertRegex(name, r"-\d+-[0-9a-f]{8}$")
        self.assertEqual(len({name.rpartition("-")[2] for name in names}), len(names))

    def test_the_diff_without_a_budget_shares_one_server_and_removes_it(self) -> None:
        status, output = self.step("rust-diff", "--base", "HEAD", "--no-budget")
        self.assertEqual(status, 0, output)
        self.assert_one_server_for_every_package()

    def test_a_full_shard_shares_one_server_and_removes_it(self) -> None:
        status, output = self.step("rust-full", "--shard", "1")
        self.assertEqual(status, 0, output)
        self.assert_one_server_for_every_package()

    def test_cargo_mutants_shares_the_gate_workers_grant_through_its_jobserver(self) -> None:
        self.environment.pop("CARGO_BUILD_JOBS", None)
        self.environment["BAUKIT_GATE_WORKERS"] = "3"
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertEqual((self.state / "jobserver-tasks").read_text(), "2")

    def test_the_job_limit_of_cargo_wins_over_the_gate_workers_grant(self) -> None:
        self.environment |= {"BAUKIT_GATE_WORKERS": "12", "CARGO_BUILD_JOBS": "4"}
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertEqual((self.state / "jobserver-tasks").read_text(), "3")

    def test_one_cargo_job_leaves_the_jobserver_none(self) -> None:
        self.environment["CARGO_BUILD_JOBS"] = "1"
        status, output = self.step()
        self.assertEqual(status, 0, output)
        self.assertEqual((self.state / "jobserver-tasks").read_text(), "0")

    def test_the_timing_of_one_package_does_not_count_as_a_full_run(self) -> None:
        estimated = "no timing from a full run yet"
        self.step("rust-full", "--shard", "1", "--package", "store")
        self.assertIn(estimated, self.step()[1])
        self.step("rust-full", "--shard", "1")
        self.assertNotIn(estimated, self.step()[1])

    def test_a_run_that_tests_no_rust_mutant_starts_no_server(self) -> None:
        self.list_mutants(rust=[])
        self.assertEqual(self.step()[0], 0)
        self.list_mutants(rust=[mutant("store")])
        self.write(".ci-gate/mutants/timing.json", '{"rust": {"seconds_per_mutant": 1000}}')
        status, output = self.step()
        self.assertIn("deferred to nightly", output)
        self.assertEqual((status, self.docker_calls()), (0, []))

    def test_a_run_with_every_mutant_tested_before_starts_no_server(self) -> None:
        self.step()
        calls = self.docker_calls()
        status, output = self.step()
        self.assertIn("earlier runs tested every changed line", output)
        self.assertEqual((status, self.docker_calls()), (0, calls))

    def test_the_tests_of_the_first_package_are_built_before_its_budget_starts(self) -> None:
        (self.state / "first-build-hangs").touch()
        for expected in (0, 1):
            status, output = self.step()
            self.assertEqual((status, self.runs(), self.docker_calls()), (expected, [], []), output)
            self.assertIn("the build of the tests finished no crate in 900 s", output)
        self.assertIn("raise build in [quality.mutants_budget_seconds]", output)
        (self.state / "first-build-hangs").unlink()
        status, output = self.step()
        self.assertEqual((status, len(self.runs())), (0, 2), output)
        self.assertEqual(
            (self.state / "first-builds").read_text().splitlines()[-1],
            "nextest run --no-run --package store --features store/default,store/postgres",
        )

    def test_a_build_keeps_to_one_compiler_wrapper(self) -> None:
        (self.state / "first-build-fails").touch()
        programs = Path(self.environment["PATH"].split(os.pathsep)[0])
        sccache = programs / "sccache"
        sccache.write_text("#!/bin/sh\n")
        sccache.chmod(0o755)
        self.environment.pop("CARGO_INCREMENTAL", None)
        built = self.shared / "target/built"
        for wrapper, chosen, kept in (
            (None, [str(sccache), "0"], False),
            ("/other/sccache", ["/other/sccache", "0"], True),
            ("", ["", None], False),
        ):
            self.environment.pop("RUSTC_WRAPPER", None)
            if wrapper is not None:
                self.environment["RUSTC_WRAPPER"] = wrapper
            self.step()
            self.assertEqual(json.loads((self.state / "wrapper").read_text()), chosen)
            self.assertEqual(built.exists(), kept)
            built.parent.mkdir(exist_ok=True)
            built.touch()

    def test_tests_that_do_not_build_fail_the_run(self) -> None:
        (self.state / "first-build-fails").touch()
        status, output = self.step()
        self.assertEqual((status, self.runs()), (1, []), output)
        self.assertIn("the unmutated tests of store do not build, exit 1", output)

    def test_every_checkout_uses_one_copy_and_waits_for_no_other_run(self) -> None:
        counts = self.state / "counts"
        self.environment["BAUKIT_GATE_COUNTS"] = str(counts)
        (self.state / "hangs").touch()
        with self.start("rust-diff", "--base", "HEAD") as process:
            self.wait_for(self.runs)
            other = self.root.with_name("other")
            run_process(["git", "worktree", "add", "-q", str(other)], cwd=self.root, check=True)
            for arguments, expected in (((), 0), (("--no-budget",), 1)):
                command = [sys.executable, "scripts/mutants.py", "rust-diff", "--base", "HEAD"]
                second = run_process(
                    [*command, *arguments],
                    cwd=other,
                    env=self.environment,
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(second.returncode, expected, second.stderr)
            process.send_signal(signal.SIGTERM)
            process.communicate(timeout=WAIT_SECONDS)
        self.assertIn("another mutation run uses", second.stderr)
        reason = "untested another checkout runs mutants on this host"
        self.assertEqual(counts.read_text().splitlines().count(reason), 1)
        self.assertEqual(len(self.runs()), 1)
        (self.state / "hangs").unlink()
        self.root = other
        self.assertEqual(self.step()[0], 0)
        self.assertFalse((other / "rust/target").exists())
        self.assertTrue((self.shared / "target/rust/debug").is_dir())

    def set_clock(self, when: str, seconds: float) -> None:
        (self.state / when).write_text(str(seconds))

    def test_the_first_unmutated_tests_take_no_time_from_the_mutants(self) -> None:
        self.set_clock("clock-after-the-unmutated-tests-of-store", 163)
        status, output = self.step()
        self.assertEqual((status, len(self.runs())), (0, 2), output)
        self.assertIn("rust mutants: the tests without a mutant took 163 s", output)
        self.assertIn("tested 2 in 0 s", output)

    def test_later_unmutated_tests_count_against_the_budget(self) -> None:
        self.set_clock("clock-after-the-unmutated-tests-of-store", 163)
        self.set_clock("clock-in-the-unmutated-tests-of-api", 163 + 60)
        status, output = self.step()
        self.assertEqual((status, len(self.runs())), (0, 2), output)
        self.assertEqual(output.count("the tests without a mutant took"), 1, output)
        self.assertIn("tested 1 in 60 s; 1 mutants left", output)

    def test_the_budget_ends_on_time_after_the_unmutated_tests_and_keeps_the_verdicts(self) -> None:
        self.list_mutants(rust=[mutant("store", 1), mutant("store", 2), mutant("api")])
        self.set_clock("clock-after-the-unmutated-tests-of-store", 163)
        (self.state / "hangs-in-the-second-mutant-of-store").touch()
        with self.start("rust-diff", "--base", "HEAD") as process:
            for line in process.stdout:
                if "the tests without a mutant took" in line:
                    break
            self.set_clock("clock.new", 163 + 60)
            (self.state / "clock.new").replace(self.state / "clock")
            output, _ = process.communicate(timeout=60)
        self.assertEqual((process.returncode, len(self.runs())), (0, 1), output)
        self.assertIn("tested 1 in 60 s; 2 mutants left", output)

    def test_unmutated_tests_that_hang_are_stopped_and_named_as_the_reason(self) -> None:
        self.set_clock("clock-in-the-unmutated-tests-of-store", 900)
        reason = "0 mutants tested, the tests without a mutant took longer than 900 s"
        for expected in (0, 1):
            (self.state / "clock").unlink(missing_ok=True)
            status, output = self.step()
            self.assertEqual((status, len(self.runs())), (expected, expected + 1), output)
            self.assertIn(reason, output)
        self.assertIn("or raise build in [quality.mutants_budget_seconds]", output)

    def test_a_server_that_is_not_ready_in_time_is_the_reason_for_an_empty_run(self) -> None:
        (self.state / "never-ready").touch()
        status, output = self.step("rust-diff", "--base", "HEAD", "--budget", "1")
        self.assertEqual((status, self.runs()), (0, []), output)
        reason = "0 mutants tested, the shared test servers were not ready in 900 s"
        self.assertIn(reason, output.splitlines()[-1])
        self.assertEqual(self.servers(), [])

    def test_a_server_that_does_not_start_fails_the_run(self) -> None:
        (self.state / "start-fails").touch()
        status, output = self.step()
        self.assertEqual((status, self.runs()), (1, []), output)
        self.assertIn("the shared PostgreSQL server did not start", output)

    def test_the_budget_stop_removes_the_server(self) -> None:
        self.use_up_the_budget_in("store")
        self.step("rust-diff", "--base", "HEAD", "--budget", "3")
        self.assertEqual(len(self.runs()), 1)
        self.assertEqual(self.servers(), [])

    def test_an_interrupted_or_killed_run_removes_the_server(self) -> None:
        (self.state / "hangs").touch()
        for stop in (signal.SIGINT, signal.SIGTERM, signal.SIGKILL):
            with self.subTest(stop.name):
                (self.state / "runs").unlink(missing_ok=True)
                with self.start("rust-diff", "--base", "HEAD") as process:
                    self.wait_for(self.runs)
                    self.assertEqual(len(self.servers()), 1)
                    process.send_signal(stop)
                    process.wait(WAIT_SECONDS)
                self.wait_for(lambda: not self.servers())

    def test_a_gate_that_stops_the_step_lets_it_remove_the_server(self) -> None:
        (self.state / "hangs").touch()
        (self.state / "slow-removal").touch()
        with self.start("rust-diff", "--base", "HEAD") as process:
            self.wait_for(self.runs)
            self.assertEqual(len(self.servers()), 1)
            run_process(
                [sys.executable, "-c", END_PROCESS_TREE, str(GATE_SCRIPTS), str(process.pid)],
                check=True,
            )
            process.wait(WAIT_SECONDS)
        self.assertEqual(self.servers(), [])

    def test_only_containers_of_the_mutated_copy_are_removed(self) -> None:
        mine = self.shared / "tree/rust/crates/store"
        elsewhere = self.root / "rust/crates/store"
        label = "dev.baukit.test.manifest-dir"
        containers = [
            {"Id": "mine", "Config": {"Labels": {label: str(mine)}}},
            {"Id": "other", "Config": {"Labels": {label: str(elsewhere)}}},
            {"Id": "unlabelled", "Config": {"Labels": {}}},
        ]
        (self.state / "leftovers.json").write_text(json.dumps(containers))
        self.step()
        removed = {call.removeprefix("rm ") for call in self.docker_calls() if call != "run"}
        self.assertIn("mine", removed)
        self.assertTrue(removed.isdisjoint({"other", "unlabelled"}))


if __name__ == "__main__":
    unittest.main()
