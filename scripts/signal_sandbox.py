"""Stops a script at any of its commands and finds what it leaves behind.

The shell traces each command and the trace prompt runs `signal_at`, which sends the signal to the
process group at the commands the test names. So a signal arrives at a known command, on a loaded
host too, and like the gate's stop it also ends the program the shell waits for. When a background
program is the one that sends it, every other process waits at its next command until it arrived.

At a few commands bash cannot parse its trap while it expands the prompt, reports a missing
parenthesis and exits with 2. It also drops a trap that comes due while it expands the prompt of
`break`. Both come from the trace alone, so such a run proves nothing, and most runs must prove
something.
"""

from __future__ import annotations

import contextlib
import os
import re
import shutil
import signal
import subprocess
import tempfile
import threading
import time
import unittest
from collections.abc import Callable, Iterator, Mapping
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, replace
from functools import partial
from pathlib import Path

from fork_stops import (
    ForkStop,
    Stopped,
    assert_stopped_at_each_fork,
    build_library,
    preloaded,
    wait_for_the_end,
)
from process_runner import start_process

ROOT = Path(__file__).resolve().parents[1]
RUN_SECONDS = 60
PROCESS_END_SECONDS = 5
PARALLEL_RUNS = 4
TRAP_CUT_OFF_BY_THE_PROMPT = re.compile(r"trap: line \d+: unexpected EOF while looking for")
IGNORES_STOP_SIGNALS = re.compile(r"@trap (?:'')? HUP INT TERM")
RECIPE_STATUS = re.compile(r"^make: \*\*\* .* Error (\d+)$", re.MULTILINE)
SIGNAL_AT = """#!/bin/sh
trap '' INT TERM HUP
cd "$FAKE_STATE"
left=nothing
for thing in left-*; do [ ! -e "$thing" ] || left=something; done
echo "${1:-fake} $left" >> commands
set -- $(wc -l commands trace)
number=$1
echo "$number $3" >> traced
for at in $STOP_AT; do
  if [ "$number" -ge "$at" ] && mkdir "sent-$at" 2> /dev/null; then
    echo "$number" >> signalled
    if kill "-$STOP_SIGNAL" "-$(cat group)"; then touch "arrived-$at"; else rmdir "sent-$at"; fi
  fi
  while [ -d "sent-$at" ] && [ ! -e "arrived-$at" ]; do /bin/sleep 0.01; done
done
"""
REMOVAL = """#!/bin/sh
cd "$FAKE_STATE"
sent() { ls | grep -c '^sent-'; }
before=$(sent)
signal_at
[ "$(sent)" != "$before" ] || exit 0
read -r stat < /proc/$$/stat
set -- ${stat##*) }
[ "$3" != "$(cat group)" ]
"""
FAKE_DOCKER = """#!/bin/sh
case "$*" in
  rm\\ * | image\\ rm\\ * | compose\\ *" down "* | *"DROP DATABASE"*) removal || exit 1 ;;
  *) signal_at ;;
esac
cd "$FAKE_STATE"
project= name= previous=
for argument in "$@"; do
  case $previous in
    -p | --project-name) project=$argument ;;
    --name) name=$argument ;;
  esac
  previous=$argument
done
[ -z "$project$name" ] || echo "$project$name" >> names
case "$*" in
  "run --rm "*) echo "script-src 'self'" ;;
  run\\ *)
    echo $$ >> processes
    [ "$STOP_SIGNAL" != INT ] || sleep 0.5
    touch "left-container-${name:=unnamed}"
    signal_at
    echo "$name" ;;
  rm\\ *) for container in "$@"; do /bin/rm -f "left-container-$container"; done ;;
  "image rm "*) /bin/rm -f left-image ;;
  buildx\\ *) exit 1 ;;
  build\\ *) touch left-image ;;
  port\\ *) echo 127.0.0.1:1 ;;
  compose\\ *" up "*) touch "left-project-$project" ;;
  compose\\ *" down "*) /bin/rm -f "left-project-$project" ;;
  compose\\ *" config --format json "*) echo '{"services": {}}' ;;
  exec\\ *"DROP DATABASE"*) /bin/rm -f left-database ;;
  exec\\ *psql*) cat > /dev/null; touch left-database ;;
  compose\\ * | logs\\ *) exit 1 ;;
esac
signal_at
"""
FAKE_RM = """#!/bin/sh
signal_at
exec /bin/rm "$@"
"""
FAKE_WAITED_FOR = """#!/bin/sh
echo $$ >> "$FAKE_STATE/processes"
[ -n "$HANGS_UNTIL" ] || exit 1
while [ "$(wc -l < "$FAKE_STATE/commands")" -lt "$HANGS_UNTIL" ]; do
  signal_at
  sleep 0.02
done
exec sleep 600
"""
NO_PROGRAM_OPEN_FOR_WRITING = threading.Lock()
IN_ITS_OWN_GROUP = ["sh", "-c", 'echo $$ > "$FAKE_STATE/group"; exec "$@"', "sh"]


def program(path: Path, text: str) -> None:
    """Writes a program that a script can start at once.

    A process that another thread starts meanwhile would hold the file open for writing until its
    own exec, and starting the program would fail with "Text file busy".
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    with NO_PROGRAM_OPEN_FOR_WRITING:
        path.write_text(text)
    path.chmod(0o755)


def start_script(command: list[str], **options) -> subprocess.Popen:
    with NO_PROGRAM_OPEN_FOR_WRITING:
        return start_process([*IN_ITS_OWN_GROUP, *command], **options)


class Sandbox:
    """A copy of a script with the files it reads, and fakes of the programs it starts."""

    def __init__(self, directory: Path) -> None:
        self.root = directory / "repository"
        self.programs = directory / "bin"
        self.state = directory / "state"
        self.temporary = directory / "tmp"
        for path in (self.root, self.programs, self.state, self.temporary):
            path.mkdir()
        self.fake("signal_at", SIGNAL_AT)
        self.fake("removal", REMOVAL)
        self.fake("docker", FAKE_DOCKER)
        self.fake("rm", FAKE_RM)
        self.fake("waited-for", FAKE_WAITED_FOR)
        self.copy("scripts/own-session.sh", "scripts/docker-retry.sh")
        self.environment = {
            **{name: value for name, value in os.environ.items() if "BAUKIT" not in name},
            "PATH": f"{self.programs}{os.pathsep}{os.environ['PATH']}",
            "HOME": str(directory),
            "TMPDIR": str(self.temporary),
            "FAKE_STATE": str(self.state),
            "PS4": "@$(signal_at trace)",
            "PYTHONDONTWRITEBYTECODE": "1",
        }

    def fake(self, name: str, text: str) -> None:
        program(self.programs / name, text)

    def copy(self, *names: str) -> None:
        for name in names:
            target = self.root / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / name, target)

    def render(self, name: str, target: str, values: dict[str, str]) -> None:
        text = (ROOT / name).read_text()
        for expression, value in values.items():
            text = text.replace(f"{{{{ {expression} }}}}", value)
        text = re.sub(r"\{%.*?%\}", "", text)
        if unfilled := sorted(set(re.findall(r"\{\{ .*? \}\}", text))):
            raise AssertionError(f"{name} has placeholders without a value: {', '.join(unfilled)}")
        program(self.root / target, text)

    def left(self) -> list[str]:
        """What the script did not remove, once the processes it stopped had time to end."""
        gives_up = time.monotonic() + PROCESS_END_SECONDS
        while (running := self.running()) and time.monotonic() < gives_up:
            time.sleep(0.02)
        for pid in running:
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
        things = [path.name for path in self.state.glob("left-*")]
        files = [f"temporary file {path.name}" for path in self.temporary.iterdir()]
        return things + files + [f"process {pid}" for pid in running]

    def running(self) -> list[int]:
        path = self.state / "processes"
        pids = map(int, path.read_text().split()) if path.exists() else ()
        return [pid for pid in pids if is_running(pid)]


def is_running(pid: int) -> bool:
    try:
        return Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()[0] != "Z"
    except (FileNotFoundError, ProcessLookupError):
        return False


def deploy_tools(sandbox: Sandbox, *names: str) -> None:
    sandbox.copy("deploy/lib/tools.sh", "deploy/lib/chart-pull.sh")
    pins = "".join(f'[tools.{name}]\nversion = "1"\n' for name in names)
    program(sandbox.root / "deploy/tools.toml", pins)
    for name in names:
        program(sandbox.root / ".tools/markers" / name, "1 linux")
        program(sandbox.root / ".tools/bin" / name, FAKE_WAITED_FOR)


Script = Callable[[Sandbox], list[str]]


@dataclass(frozen=True)
class Stop:
    """A signal to the process group at each of these commands."""

    at: tuple[int, ...] = ()
    signal: str = "TERM"
    waiting: bool = False


@dataclass(frozen=True)
class Run:
    left: list[str]
    trace: list[str]
    commands: list[str]
    traced: dict[int, int]
    names: set[str]
    status: int
    first_signal: int | None
    cut_off_by_the_prompt: bool

    def traced_before(self, command: int | None) -> int:
        return self.traced.get(command, 0) if command else 0

    def end_of_the_script(self) -> int:
        """The number of the command that ends the script and calls its cleanup."""
        ignores = next(n for n, line in enumerate(self.trace) if IGNORES_STOP_SIGNALS.search(line))
        numbers = range(1, len(self.commands) + 1)
        return next(n for n in numbers if self.traced_before(n) >= ignores - 2)

    def proves_something(self) -> bool:
        if not self.first_signal or self.cut_off_by_the_prompt:
            return False
        interrupted = self.trace[self.traced_before(self.first_signal) :][:1]
        return not any(re.match(r"@+break\b", line) for line in interrupted)

    def signalled_in_its_cleanup(self) -> bool:
        lines = self.trace[: self.traced_before(self.first_signal)]
        return any(IGNORES_STOP_SIGNALS.search(line) for line in lines)

    def after_the_traps(self) -> int:
        """The number of the first command that follows the last trap on a stop signal."""
        for line, text in enumerate(self.trace):
            if re.search(r"^@+trap (?!''|-| ).* TERM\b", text):
                numbers = range(1, len(self.commands) + 1)
                return next(number for number in numbers if self.traced_before(number) > line)
        raise AssertionError("the script sets no trap that ends it on SIGTERM")

    def programs_until(self, last: int) -> list[int]:
        """The numbers of the fake programs from the last trap on, and `last`."""
        numbers = range(self.after_the_traps(), last)
        return [n for n in numbers if self.commands[n - 1].startswith("fake")] + [last]

    def first_with_something_left(self) -> int:
        start = self.after_the_traps()
        numbers = range(start, len(self.commands) + 1)
        return next((n for n in numbers if self.commands[n - 1].endswith("something")), start)


NO_STOP = Stop()


def end_status(stop: Stop) -> int:
    return 128 + signal.Signals[f"SIG{stop.signal}"]


def run(script: Script, stop: Stop = NO_STOP) -> Run:
    with tempfile.TemporaryDirectory() as directory:
        sandbox = Sandbox(Path(directory))
        command = script(sandbox)
        if command[0] != "make":
            command.insert(1, "-x")
        trace = sandbox.state / "trace"
        (sandbox.state / "commands").touch()
        with (
            trace.open("w") as output,
            start_script(
                command,
                cwd=sandbox.root,
                env={
                    **sandbox.environment,
                    "STOP_AT": " ".join(map(str, stop.at)),
                    "STOP_SIGNAL": stop.signal,
                    "HANGS_UNTIL": str(stop.at[0]) if stop.waiting else "",
                },
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=output,
                start_new_session=True,
            ) as process,
        ):
            try:
                process.wait(RUN_SECONDS)
            except subprocess.TimeoutExpired as error:
                error.add_note("".join(trace.read_text(errors="replace").splitlines(True)[-20:]))
                raise
            finally:
                left = sandbox.left()
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
        commands = (sandbox.state / "commands").read_text().splitlines()
        lines = sandbox.state / "traced"
        if not lines.exists():
            raise AssertionError(
                f"no command of the script was traced, exit status {process.returncode}, "
                f"output:\n{trace.read_text(errors='replace')}"
            )
        traced = dict(map(int, line.split()) for line in lines.read_text().splitlines())
        signals = list(sandbox.state.glob("sent-*"))
        output = trace.read_text(errors="replace")
        recipe = RECIPE_STATUS.findall(output)
        cut_off = bool(TRAP_CUT_OFF_BY_THE_PROMPT.search(output))
        names = sandbox.state / "names"
        named = set(names.read_text().split()) if names.exists() else set()
        signalled = sandbox.state / "signalled"
        first_signal = int(signalled.read_text().split()[0]) if signals else None
        return Run(
            left,
            output.splitlines(),
            commands,
            traced,
            named,
            int(recipe[-1]) if recipe else process.returncode,
            first_signal,
            cut_off,
        )


def stops(script: Script, undisturbed: Run, waiting: bool) -> Iterator[Stop]:
    """One signal at each command once something can be left, and two at each cleanup command.

    SIGINT comes at the programs before that too: a background job ignores it, so a `docker run` can
    go on during the cleanup. A script that waits for its background jobs is `waiting`.
    """
    first = undisturbed.first_with_something_left()
    end = len(undisturbed.commands)
    yield from (Stop((number,), signal="INT") for number in undisturbed.programs_until(first))
    yield Stop((first,), signal="HUP")
    yield from (Stop((number,)) for number in range(first, end + 1))
    for start in [Stop((first,)), Stop((end + 1,), waiting=True)][: 1 + waiting]:
        cleaned_up = len(run(script, start).commands)
        for second in range(start.at[0] + 1, cleaned_up + 1):
            yield replace(start, at=(*start.at, second))


def assert_cleaned_up(
    test: unittest.TestCase, scripts: Mapping[str, Script], waiting: tuple[str, ...] = ()
) -> None:
    """Stops each script at every command and fails when something of it is left."""
    for ignored, handler in (
        (signal.SIGHUP, signal.SIG_DFL),
        (signal.SIGINT, signal.default_int_handler),
    ):
        test.addCleanup(signal.signal, ignored, signal.signal(ignored, handler))
    with ThreadPoolExecutor(PARALLEL_RUNS) as pool:
        undisturbed = dict(zip(scripts, pool.map(run, scripts.values()), strict=True))
        listed = pool.map(
            lambda name: list(stops(scripts[name], undisturbed[name], name in waiting)), scripts
        )
        chosen = dict(zip(scripts, listed, strict=True))
        started = {
            name: [pool.submit(run, scripts[name], stop) for stop in stops_of_script]
            for name, stops_of_script in chosen.items()
        }
        for name, futures in started.items():
            with test.subTest(name):
                ends = [future.result() for future in futures]
                proofs = {
                    stop: end
                    for stop, end in zip(chosen[name], ends, strict=True)
                    if end.proves_something()
                }
                leaks = {stop: end.left for stop, end in proofs.items() if end.left}
                test.assertEqual(leaks, {})
                statuses = {
                    stop: end.status
                    for stop, end in proofs.items()
                    if end.status != end_status(stop)
                    and stop.at[0] < undisturbed[name].end_of_the_script()
                    and not end.signalled_in_its_cleanup()
                }
                test.assertEqual(statuses, {}, "the script does not end with 128 + the signal")
                test.assertGreater(len(proofs), len(ends) / 2, "most runs prove nothing")


def run_to_a_fork(
    script: Script, library: Path, stop: ForkStop, programs_hang: bool
) -> Stopped | None:
    with tempfile.TemporaryDirectory() as directory:
        sandbox = Sandbox(Path(directory))
        command = preloaded(library, sandbox.state / "forks", stop, script(sandbox))
        for name in ("commands", "trace"):
            (sandbox.state / name).touch()
        with start_script(
            command,
            cwd=sandbox.root,
            env={
                **sandbox.environment,
                "STOP_AT": "",
                "STOP_SIGNAL": "HUP",
                "HANGS_UNTIL": "0" if programs_hang else "",
            },
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        ) as process:
            return wait_for_the_end(process, sandbox.state / "forks", stop, sandbox.left)


def assert_cleaned_up_at_each_fork(
    test: unittest.TestCase,
    scripts: Mapping[str, Script],
    own_status: int = 129,
    hang: bool = False,
) -> None:
    """Stops each script right after each of its forks, see fork_stops.py."""
    test.addCleanup(signal.signal, signal.SIGHUP, signal.signal(signal.SIGHUP, signal.SIG_DFL))
    with tempfile.TemporaryDirectory() as directory:
        library = build_library(Path(directory))
        for name, script in scripts.items():
            with test.subTest(name):
                assert_stopped_at_each_fork(
                    test,
                    partial(run_to_a_fork, script, library, programs_hang=hang),
                    own_status,
                )


def assert_names_of_its_own(test: unittest.TestCase, scripts: Mapping[str, Script]) -> None:
    """Containers and projects carry a random part, so two runs on a host never share a name."""
    for name, script in scripts.items():
        with test.subTest(name):
            names = run(script).names
            test.assertTrue(names)
            for chosen in names:
                test.assertRegex(chosen, r"-\d+-[0-9a-f]{8}(-|$)")
