#!/usr/bin/env python3
"""Runs a gate step on another host over SSH while this one is busy, or first when preferred.

Off by default. A step leaves when `[gate.remote.STEP]` in `baukit.toml` names it, a host file
outside the repository lists a host, and either `BAUKIT_GATE_REMOTE=prefer` is set or the
admission sample says this host is busy:

    [gate.remote.playwright]
    memory-gib = 10                        # the step's memory limit on the other host
    shards = 2                             # at most this many hosts share the step
    prepare = ["web-install", "web-build"] # runs there first; default: all it runs after
    environment = ["E2E_WEB_PORT"]         # variables that go along
    workers = 4                            # at most this many workers on the other host

    # $XDG_CONFIG_HOME/baukit/gate-hosts.toml, or the file BAUKIT_GATE_HOSTS names
    [[host]]
    name = "builder"               # the name the log shows
    ssh = "builder"                # the destination for ssh
    path = ["~/.local/share/mise/shims"]
    environment = { DOCKER_HOST = "unix:///run/user/1000/docker.sock" }

At the start of a run `connect` pushes the commit to each host and asks it for its tool versions.
`gate_remote.py run REQUEST` then runs one step: it claims free hosts, streams their logs and ends
with exit NO_HOST_EXIT when no host is free. A shard that fails, loses its host or reports no
result fails the step.
"""

from __future__ import annotations

import hashlib
import io
import json
import os
import queue
import re
import shlex
import shutil
import subprocess
import sys
import tarfile
import threading
import time
import tomllib
from collections.abc import Callable, Collection, Iterable, Mapping
from concurrent.futures import ThreadPoolExecutor
from contextlib import suppress
from dataclasses import asdict, dataclass, field
from pathlib import Path

import gate_counts
from gate_counts import COUNTS_DIRECTORY, COUNTS_VARIABLE, CountError, Record, parse_record
from gate_disk import required_floor_gb
from gate_remote_host import DEPENDENCY_DIRECTORY, EVENT_PREFIX, NO_STORE_SUFFIX, REF_ROOT
from gate_results import (
    Git,
    ResultCache,
    cache_root,
    context_variables,
    dirty_reason,
    path_dependency_reason,
    probe_commands,
    repo_id,
    step_environment,
)
from process_runner import run_process, start_process

HOSTS_VARIABLE = "BAUKIT_GATE_HOSTS"
SWITCH_VARIABLE = "BAUKIT_GATE_REMOTE"
SILENCE_VARIABLE = "BAUKIT_GATE_REMOTE_SILENCE_SECONDS"
ASK_VARIABLE = "BAUKIT_GATE_REMOTE_ASK_SECONDS"
SWITCHED_OFF = "off"
SWITCH_AUTO = "auto"
SWITCH_PREFER = "prefer"
SWITCH_MODES = frozenset({SWITCH_AUTO, SWITCH_PREFER, SWITCHED_OFF})
NO_HOST_EXIT = 75
REMOTE_DIRECTORY = "remote"
DEFAULT_DIRECTORY = ".cache/baukit/gate-remote"
DEFAULT_SILENCE_SECONDS = 60.0
BEATS_PER_SILENCE = 12
DEFAULT_ASK_SECONDS = 60.0
PREPARE_TIMEOUT_SECONDS = 60
PUSH_TIMEOUT_SECONDS = 600
READY_TIMEOUT_SECONDS = 60
END_TIMEOUT_SECONDS = 120
ANSWER_POLL_SECONDS = 0.2
RUN_ID_LENGTH = 12
STEP_KEYS = frozenset({"memory-gib", "shards", "prepare", "environment", "workers"})
HOST_KEYS = frozenset(
    {
        "name",
        "ssh",
        "directory",
        "lock",
        "slots",
        "path",
        "environment",
        "slice",
        "reserve-gib",
        "playwright-image",
    }
)
DEFAULT_SLICE = "agents.slice"
SAFE_SLICE = re.compile(r"[A-Za-z0-9_]+(-[A-Za-z0-9_]+)*\.slice")
# These need the Android SDK, an emulator or this host's Docker images, or they leave files that
# later steps read.
LOCAL_STEPS = frozenset(
    {
        "android-build",
        "android-boot",
        "android-e2e",
        "images",
        "native-unit",
        "web-install",
        "web-build",
        "mobile-install",
    }
)
VARIABLE = re.compile(r"[A-Z_][A-Z0-9_]*")
SECRET_VARIABLE = re.compile(
    r"TOKEN|SECRET|PASSW|CREDENTIAL|PRIVATE|APIKEY|DSN|DATABASE_URL|^DOCKER_|^SSH_|^GIT_"
    r"|(?:^|_)(?:O?AUTH|AUTHORIZATION|KEYS?)(?:_|$)"
)
LOCKED_GIT_SOURCE = re.compile(r'^source = "git\+([^?#"]+)[^#"]*#([0-9a-f]{40})"$', re.MULTILINE)
URL_PASSWORD = re.compile(r"//[^/@]*:[^/@]*@")
DEPENDENCY_KEY_LENGTH = 16
SAFE_DESTINATION = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_.@-]*")
SAFE_DIRECTORY = re.compile(r"[A-Za-z0-9_.][A-Za-z0-9_./-]*")
# ssh sees no other variable, so a SendEnv in the user's configuration has nothing to send.
SSH_VARIABLES = ("PATH", "HOME", "USER", "LOGNAME", "SSH_AUTH_SOCK", "TMPDIR")
SSH_OPTIONS = (
    "BatchMode=yes",
    "StrictHostKeyChecking=yes",
    "UpdateHostKeys=no",
    "ForwardAgent=no",
    "ForwardX11=no",
    "ClearAllForwardings=yes",
    "PermitLocalCommand=no",
    "RemoteCommand=none",
    "RequestTTY=no",
    "ControlMaster=no",
    "ControlPath=none",
    "ConnectTimeout=10",
    "ServerAliveInterval=15",
    "ServerAliveCountMax=4",
)
SETTING_PREFIX = "BAUKIT_"
RUNNER_PREFIX = "BAUKIT_GATE_"
# The gate's own variables that say what a step has to check.
SCOPE_VARIABLES = (
    "BAUKIT_GATE_MODE",
    "BAUKIT_GATE_TOKENS",
    "BAUKIT_GATE_RUST_PACKAGES",
    "BAUKIT_GATE_RUN_ID",
)
MISE_FILE = Path("mise.toml")
PINNED_TOOLS = {"node": "node", "npm:corepack": "corepack"}
PINNED_PROBE_PREFIX = "pinned-"
RUSTC_WRAPPER_PROBE = "rustc-wrapper"
RUSTC_WRAPPER_COMMAND = (
    'if [ -z "${RUSTC_WRAPPER:-}" ]; then echo none; else '
    'echo "$(basename "$RUSTC_WRAPPER") $("$RUSTC_WRAPPER" --version)"; fi'
)
PROGRAM_FILES = ("gate_remote_host.py", "gate_disk.py")


class RemoteError(Exception):
    """A host that cannot run a step."""


@dataclass(frozen=True)
class RemoteStep:
    name: str
    memory_gib: int
    shards: int = 1
    environment: tuple[str, ...] = ()
    prepare: tuple[str, ...] | None = None
    workers: int | None = None


@dataclass(frozen=True)
class Host:
    name: str
    ssh: str
    directory: str = DEFAULT_DIRECTORY
    lock: str = ""
    slots: tuple[str, ...] = ()
    path: tuple[str, ...] = ()
    environment: dict[str, str] = field(default_factory=dict, hash=False)
    slice: str = DEFAULT_SLICE
    reserve_gib: int = 0
    playwright_image: bool = False

    def request(self) -> dict:
        return {
            "lock": self.lock,
            "slots": list(self.slots),
            "path": list(self.path),
            "environment": self.environment,
            "slice": self.slice,
            "reserve_gib": self.reserve_gib,
            "playwright_image": self.playwright_image,
        }


@dataclass(frozen=True)
class GitDependency:
    """A commit that a Cargo.lock of the run takes from a git repository, and the repository in this
    host's cargo cache that holds it."""

    url: str
    commit: str
    database: Path

    def key(self) -> str:
        return hashlib.sha256(self.url.encode()).hexdigest()[:DEPENDENCY_KEY_LENGTH]


@dataclass(frozen=True)
class Run:
    """The commit of one gate run on every host, and the URL of each git dependency by its key."""

    name: str
    repository: str
    refs: dict[str, str]
    dependencies: dict[str, str] = field(default_factory=dict)


def earlier_steps(step: str, after: Mapping[str, tuple[str, ...]]) -> list[str]:
    """Every step that has to end before this one starts, in an order that works."""
    found: list[str] = []
    for earlier in after.get(step, ()):
        found.extend(
            name for name in [*earlier_steps(earlier, after), earlier] if name not in found
        )
    return found


@dataclass(frozen=True)
class GateFacts:
    """What this gate run knows and a host needs. `after` maps each step to those it runs after."""

    script: tuple[str, ...]
    settings: str
    after: Mapping[str, tuple[str, ...]]
    workers: dict[str, int | None]
    worker_memory_mb: int
    manifest: dict

    def steps_for(self, step: RemoteStep) -> list[str]:
        """The steps a host runs for this one, which comes last."""
        if step.prepare is not None:
            return [*step.prepare, step.name]
        return [*earlier_steps(step.name, self.after), step.name]


@dataclass(frozen=True)
class Remote:
    """The steps that may leave and the hosts that answered, or none of either."""

    steps: dict[str, RemoteStep] = field(default_factory=dict)
    hosts: tuple[Host, ...] = ()
    run: Run = Run("", "", {})
    gate: GateFacts | None = None
    prefer: bool = False


def remote_table(settings: Mapping) -> object:
    gate = settings.get("gate", {})
    return gate.get("remote", {}) if isinstance(gate, dict) else {}


def positive(value: object) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and value >= 1


def environment_error(key: str, table: dict) -> str | None:
    variables = table.get("environment", [])
    if not isinstance(variables, list) or not all(
        isinstance(variable, str) and VARIABLE.fullmatch(variable) for variable in variables
    ):
        return f"gate: {key}.environment must be a list of variable names"
    if secrets := [variable for variable in variables if SECRET_VARIABLE.search(variable)]:
        return (
            f"gate: {key}.environment names {', '.join(secrets)}; a step that needs a secret or "
            "this host's credentials can't run on another host"
        )
    return None


def stale_files_error(
    key: str, step: str, prepare: list[str], after: Mapping[str, tuple[str, ...]]
) -> str | None:
    """The kept checkout still holds the files of an earlier commit, so a step that reads the files
    of another one needs it to run there first."""
    for position, name in enumerate([*prepare, step]):
        needed = [earlier for earlier in earlier_steps(name, after) if earlier in LOCAL_STEPS]
        if missing := [earlier for earlier in needed if earlier not in prepare[:position]]:
            return (
                f"gate: {key}.prepare must run {', '.join(missing)} before {name}, which reads "
                "its files; otherwise it finds those of an earlier commit"
            )
    return None


def prepare_error(
    step: str, key: str, table: dict, after: Mapping[str, tuple[str, ...]]
) -> str | None:
    if "prepare" not in table:
        return None
    prepare = table["prepare"]
    if not isinstance(prepare, list) or not all(isinstance(step, str) for step in prepare):
        return f"gate: {key}.prepare must be a list of step names"
    if unknown := sorted(set(prepare) - set(after)):
        return f"gate: {key}.prepare names unknown steps: {', '.join(unknown)}"
    return stale_files_error(key, step, prepare, after)


def step_error(name: str, table: object, after: Mapping[str, tuple[str, ...]]) -> str | None:
    key = f"gate.remote.{name}"
    if not isinstance(table, dict):
        return f"gate: {key} must be a table"
    if unknown := sorted(set(table) - STEP_KEYS):
        return f"gate: {key} has unknown keys: {', '.join(unknown)}"
    if not positive(table.get("memory-gib")):
        return f"gate: {key}.memory-gib must be a positive integer, the step's memory limit"
    if not positive(table.get("shards", 1)):
        return f"gate: {key}.shards must be a positive integer"
    if "workers" in table and not positive(table["workers"]):
        return f"gate: {key}.workers must be a positive integer, the most workers on a host"
    return environment_error(key, table) or prepare_error(name, key, table, after)


def remote_error(
    settings: Mapping, after: Mapping[str, tuple[str, ...]], light_steps: Collection[str]
) -> str | None:
    """Why `[gate.remote]` is wrong. `after` maps each step to those it runs after."""
    table = remote_table(settings)
    if not isinstance(table, dict):
        return "gate: gate.remote must be a table of step names"
    if unknown := sorted(set(table) - set(after)):
        return f"gate: gate.remote names unknown steps: {', '.join(unknown)}"
    if local := sorted(set(table) & LOCAL_STEPS):
        return f"gate: gate.remote names steps that this host needs itself: {', '.join(local)}"
    if light := sorted(set(table) & set(light_steps)):
        return f"gate: gate.remote names light steps, which never leave: {', '.join(light)}"
    errors = (step_error(name, entry, after) for name, entry in table.items())
    return next(filter(None, errors), None)


def remote_steps(settings: Mapping) -> dict[str, RemoteStep]:
    return {
        name: RemoteStep(
            name,
            entry["memory-gib"],
            entry.get("shards", 1),
            tuple(entry.get("environment", [])),
            tuple(entry["prepare"]) if "prepare" in entry else None,
            entry.get("workers"),
        )
        for name, entry in dict(remote_table(settings)).items()
    }


def hosts_file(environment: Mapping[str, str]) -> Path:
    named = environment.get(HOSTS_VARIABLE)
    if named:
        return Path(named).expanduser()
    config = environment.get("XDG_CONFIG_HOME") or str(Path.home() / ".config")
    return Path(config) / "baukit" / "gate-hosts.toml"


def parse_host(entry: dict) -> Host:
    if unknown := sorted(set(entry) - HOST_KEYS):
        raise RemoteError(f"a host has unknown keys: {', '.join(unknown)}")
    ssh, directory = str(entry.get("ssh", "")), str(entry.get("directory", DEFAULT_DIRECTORY))
    if not SAFE_DESTINATION.fullmatch(ssh):
        raise RemoteError(f"a host needs an ssh destination of letters, digits and _.@-: {ssh!r}")
    if not SAFE_DIRECTORY.fullmatch(directory) or ".." in directory.split("/"):
        raise RemoteError(f"directory of {ssh} must be a plain path below its home: {directory!r}")
    slots = entry.get("slots", [])
    if not isinstance(slots, list) or not all(
        isinstance(slot, str) and slot.startswith(("/", "~/")) for slot in slots
    ):
        raise RemoteError(f"slots of {ssh} must be a list of absolute paths")
    slice_name = entry.get("slice", DEFAULT_SLICE)
    if not isinstance(slice_name, str) or not SAFE_SLICE.fullmatch(slice_name):
        raise RemoteError(f"slice of {ssh} must be a plain name ending in .slice: {slice_name!r}")
    reserve = entry.get("reserve-gib", 0)
    if not isinstance(reserve, int) or isinstance(reserve, bool) or reserve < 0:
        raise RemoteError(f"reserve-gib of {ssh} must be an integer of 0 or more")
    playwright_image = entry.get("playwright-image", False)
    if not isinstance(playwright_image, bool):
        raise RemoteError(f"playwright-image of {ssh} must be true or false")
    variables = {str(name): str(value) for name, value in entry.get("environment", {}).items()}
    if unkeyed := sorted(name for name in variables if name.startswith(SETTING_PREFIX)):
        raise RemoteError(
            f"environment of {ssh} sets {', '.join(unkeyed)}, which can change what a step checks "
            "without a trace in the result cache; name it in gate.remote.STEP.environment"
        )
    return Host(
        str(entry.get("name", ssh)),
        ssh,
        directory,
        str(entry.get("lock", "")),
        tuple(slots),
        tuple(map(str, entry.get("path", []))),
        variables,
        slice_name,
        reserve,
        playwright_image,
    )


def read_hosts(path: Path, repository: Path) -> tuple[Host, ...]:
    """The hosts of the host file. RemoteError when it is missing, wrong or in the repository."""
    if path.resolve().is_relative_to(repository.resolve()):
        raise RemoteError(f"{path} lies in the repository; host names stay out of it")
    try:
        entries = tomllib.loads(path.read_text(encoding="utf-8")).get("host", [])
    except FileNotFoundError:
        raise RemoteError(f"no host file at {path}") from None
    except (OSError, ValueError) as error:
        raise RemoteError(f"{path}: {error}") from None
    hosts = tuple(map(parse_host, entries))
    if not hosts:
        raise RemoteError(f"{path} lists no [[host]]")
    if len({host.name for host in hosts}) != len(hosts):
        raise RemoteError(f"{path} gives two hosts the same name")
    return hosts


def ssh_command() -> list[str]:
    return ["ssh", *(part for option in SSH_OPTIONS for part in ("-o", option))]


def ssh_environment() -> dict[str, str]:
    return {name: os.environ[name] for name in SSH_VARIABLES if name in os.environ}


def on_host(host: Host, script: str) -> list[str]:
    return [*ssh_command(), host.ssh, "--", shlex.join(["sh", "-c", script])]


def last_line(text: str) -> str:
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    return lines[-1] if lines else "no message"


def program_archive() -> bytes:
    """The host program and the modules it imports, as a tar file."""
    runner = sys.modules[run_process.__module__].__file__ or ""
    paths = [*(Path(__file__).with_name(name) for name in PROGRAM_FILES), Path(runner)]
    archive = io.BytesIO()
    with tarfile.open(fileobj=archive, mode="w") as files:
        for path in paths:
            files.add(path.resolve(), arcname=path.name)
    return archive.getvalue()


def program(host: Host, run: Run) -> str:
    return f"{host.directory}/programs/{run.name}"


def checked(
    command: list[str],
    timeout: float,
    *,
    environment: dict[str, str] | None = None,
    stdin: bytes = b"",
) -> subprocess.CompletedProcess:
    try:
        result = run_process(
            command,
            input=stdin,
            capture_output=True,
            timeout=timeout,
            env=ssh_environment() if environment is None else environment,
        )
    except subprocess.TimeoutExpired:
        raise RemoteError(f"no answer within {timeout:.0f} s") from None
    if result.returncode:
        raise RemoteError(last_line(result.stderr.decode(errors="replace")))
    return result


def dependency_repositories(host: Host, run: Run, sources: Iterable[GitDependency]) -> str:
    """The script that creates a bare repository on the host for each git dependency. Its HEAD
    names the locked commit, because cargo fetches HEAD with it."""
    repositories = {}
    for source in sources:
        path = f"{host.directory}/{run.repository}/{DEPENDENCY_DIRECTORY}/{source.key()}.git"
        repositories.setdefault(path, f"refs/heads/{source.commit}")
    return "".join(
        f" && git init --quiet --bare {path} && git -C {path} symbolic-ref HEAD {ref}"
        for path, ref in repositories.items()
    )


def prepare(host: Host, run: Run, sources: tuple[GitDependency, ...] = ()) -> None:
    """Puts the host program, the commit and the commits of its git dependencies on the host."""
    target, checkout = program(host, run), f"{host.directory}/{run.repository}/checkout"
    script = (
        f"umask 077 && mkdir -p {target} {checkout} && tar -xf - -C {target} && "
        f"git init --quiet {checkout}{dependency_repositories(host, run, sources)}"
    )
    checked(on_host(host, script), PREPARE_TIMEOUT_SECONDS, stdin=program_archive())
    refs = [f"{commit}:{REF_ROOT}/{run.name}/{name}" for name, commit in run.refs.items()]
    pushed(Path(), host, checkout, refs)
    for source in sources:
        target = f"{host.directory}/{run.repository}/{DEPENDENCY_DIRECTORY}/{source.key()}.git"
        pushed(source.database, host, target, [f"{source.commit}:refs/heads/{source.commit}"])


def pushed(repository: Path, host: Host, target: str, refs: list[str]) -> None:
    options = ["--quiet", "--force", "--no-verify", "--no-follow-tags", "--recurse-submodules=no"]
    push = ["git", "-C", str(repository), "push", *options, f"{host.ssh}:{target}", *refs]
    environment = {
        **ssh_environment(),
        "GIT_SSH_COMMAND": shlex.join(ssh_command()),
        "GIT_SSH_VARIANT": "ssh",
        "GIT_TERMINAL_PROMPT": "0",
    }
    checked(push, PUSH_TIMEOUT_SECONDS, environment=environment)


def host_program(host: Host, run: Run, action: str) -> list[str]:
    script = f"exec python3 -u {program(host, run)}/gate_remote_host.py {action} {host.directory}"
    return on_host(host, script)


def parse_event(line: str) -> dict | None:
    if not line.startswith(EVENT_PREFIX):
        return None
    return json.loads(line[len(EVENT_PREFIX) :])


def pinned_versions(mise_file: Path) -> dict[str, str]:
    """The Node and corepack that `mise.toml` pins by number, by command name."""
    if not mise_file.is_file():
        return {}
    tools = tomllib.loads(mise_file.read_text(encoding="utf-8")).get("tools", {})
    pins = {}
    for tool, command in PINNED_TOOLS.items():
        entry = tools.get(tool)
        version = entry.get("version") if isinstance(entry, dict) else entry
        if isinstance(version, str) and version[:1].isdigit():
            pins[command] = version
    return pins


def differs_from_pin(version: str, pin: str) -> bool:
    return not f"{version.removeprefix('v')}.".startswith(f"{pin}.")


def local_version(command: str, environment: Mapping[str, str]) -> str | None:
    program = shutil.which(command, path=environment.get("PATH"))
    if program is None:
        return None
    result = run_process(
        [program, "--version"], env=environment, capture_output=True, text=True, check=False
    )
    return result.stdout.strip() if result.returncode == 0 else None


def local_pins_error(mise_file: Path, environment: Mapping[str, str]) -> str | None:
    """Names each tool on this machine that is not the one `mise.toml` pins."""
    wrong = []
    for command, pin in pinned_versions(mise_file).items():
        version = local_version(command, environment)
        if version is None or differs_from_pin(version, pin):
            wrong.append(f"{command} is {version or 'missing'}, mise.toml pins {pin}")
    if not wrong:
        return None
    return (
        f"{'; '.join(wrong)}. Workflows use the pinned versions, so a pass here would not count "
        "for them. Run mise install and start the gate with mise exec -- in front"
    )


def check_pins(versions: dict[str, str], pins: Mapping[str, str]) -> None:
    """Takes the probes of the pinned tools out of `versions`. A step on a host with another
    version would pass or fail with a tool that no workflow uses."""
    for command, pin in pins.items():
        answer = versions.pop(f"{PINNED_PROBE_PREFIX}{command}")
        code, _, output = answer.partition(":")
        if code != "0" or differs_from_pin(output, pin):
            raise RemoteError(
                f"{command} is {output or answer}, mise.toml pins {pin}; run mise install in a "
                "checkout there and list the mise shims first in its path"
            )


def probe_host(host: Host, run: Run, probes: Mapping[str, str]) -> dict[str, str]:
    """The host's output of every probe command, with its rustc wrapper. A host whose Node or
    corepack is not the pinned one is a RemoteError."""
    pins = pinned_versions(MISE_FILE)
    pinned_probes = {f"{PINNED_PROBE_PREFIX}{name}": f"{name} --version" for name in pins}
    request = {
        "host": host.request(),
        "repository": run.repository,
        "run": run.name,
        "probes": {**probes, **pinned_probes, RUSTC_WRAPPER_PROBE: RUSTC_WRAPPER_COMMAND},
    }
    stdin = f"{json.dumps(request)}\n".encode()
    result = checked(host_program(host, run, "probe"), PREPARE_TIMEOUT_SECONDS, stdin=stdin)
    for line in result.stderr.decode(errors="replace").splitlines():
        event = parse_event(line)
        if event is not None and event["event"] == "probed":
            check_pins(event["versions"], pins)
            return event["versions"]
    raise RemoteError("it reported no tool versions")


def connect(
    hosts: Iterable[Host],
    run: Run,
    probes: Mapping[str, str],
    sources: tuple[GitDependency, ...] = (),
) -> tuple[dict[Host, dict[str, str]], list[str]]:
    """Prepare every host at once. Returns the tool versions of those that answer, and a line for
    each one that does not."""

    def reach(host: Host) -> dict[str, str] | RemoteError:
        try:
            prepare(host, run, sources)
            return probe_host(host, run, probes)
        except RemoteError as error:
            return error

    hosts = tuple(hosts)
    with ThreadPoolExecutor(max_workers=max(1, len(hosts))) as pool:
        answers = dict(zip([host.name for host in hosts], pool.map(reach, hosts), strict=True))
    reached = {}
    lines = []
    for host in hosts:
        answer = answers[host.name]
        if isinstance(answer, RemoteError):
            lines.append(f"remote: {host.name} left out: {answer}")
        else:
            reached[host] = answer
    return reached, lines


def write_request(
    remote: Remote, gate: GateFacts, step: str, environment: Mapping[str, str], path: Path
) -> None:
    """What `gate_remote.py run` reads: everything about one step but the hosts it claims."""
    settings = remote.steps[step]
    steps = gate.steps_for(settings)
    names = [*SCOPE_VARIABLES, *settings.environment]
    request = {
        "step": step,
        "settings": gate.settings,
        "run": asdict(remote.run),
        "hosts": [asdict(host) for host in remote.hosts],
        "shards": settings.shards,
        "silence_seconds": float(environment.get(SILENCE_VARIABLE) or DEFAULT_SILENCE_SECONDS),
        "host_request": {
            "repository": remote.run.repository,
            "run": remote.run.name,
            "git_dependencies": remote.run.dependencies,
            "script": list(gate.script),
            "steps": steps,
            "memory_gib": settings.memory_gib,
            # BAUKIT_GATE_DISK_FLOOR_GB is about this host, so it does not go along.
            "disk_floor_gb": required_floor_gb(gate.manifest, steps, {}),
            "worker_memory_mb": gate.worker_memory_mb,
            "workers": gate.workers,
            "max_workers": settings.workers,
            "environment": {
                **{name: environment[name] for name in names if name in environment},
                "BAUKIT_GATE_BASE": remote.run.refs.get("base", ""),
                "BAUKIT_GATE_STEPS": " ".join(steps),
            },
        },
    }
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(request), encoding="utf-8")


def request_file(log_directory: Path, step: str) -> Path:
    return log_directory / REMOTE_DIRECTORY / f"{step}.request.json"


def claim_file(log_directory: Path, step: str) -> Path:
    """Exists from the moment hosts took the step. Holds their names."""
    return log_directory / REMOTE_DIRECTORY / f"{step}.hosts.json"


def ended_file(log_directory: Path, step: str) -> Path:
    """Holds the names of the hosts that are done with the step and cleaned up after it."""
    return log_directory / REMOTE_DIRECTORY / f"{step}.ended.json"


def reruns_file(log_directory: Path, step: str) -> Path:
    """Holds the cargo jobs that the last try had, by host, when a build there went over its
    memory limit and ran again."""
    return log_directory / REMOTE_DIRECTORY / f"{step}.reruns.json"


def rerun_jobs(log_directory: Path, step: str) -> dict[str, int]:
    try:
        return json.loads(reruns_file(log_directory, step).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}


def host_names(path: Path) -> list[str]:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return []


def claimed_hosts(log_directory: Path, step: str) -> list[str]:
    return host_names(claim_file(log_directory, step))


class Connection:
    """One host that runs the step or a shard of it."""

    def __init__(self, host: Host, run: Run, request: dict):
        self.host = host
        self.events: queue.Queue[dict | None] = queue.Queue()
        self.prefix = b""
        self.end: dict | None = None
        self.rerun_jobs: int | None = None
        self.process = start_process(
            host_program(host, run, "run"),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=ssh_environment(),
        )
        self.readers = [
            threading.Thread(target=self.read_events, daemon=True),
            threading.Thread(target=self.read_log, daemon=True),
        ]
        for reader in self.readers:
            reader.start()
        self.send({**request, "host": host.request()})

    def send(self, message: dict | None) -> None:
        """Sends a request, or an empty line that only says the gate is alive."""
        line = b"\n" if message is None else f"{json.dumps(message)}\n".encode()
        stdin = self.process.stdin
        if stdin is not None:
            with suppress(OSError, ValueError):
                stdin.write(line)
                stdin.flush()

    def read_events(self) -> None:
        for raw in self.process.stderr or ():
            line = raw.decode(errors="replace")
            event = parse_event(line)
            if event is None:
                self.write(raw)
            else:
                self.events.put(event)
        self.events.put(None)

    def read_log(self) -> None:
        for line in self.process.stdout or ():
            self.write(line)

    def write(self, line: bytes) -> None:
        sys.stdout.buffer.write(self.prefix + line)
        sys.stdout.buffer.flush()

    def refusal(self) -> str | None:
        """Why the host does not take the step, or None once it holds its lock for it."""
        try:
            event = self.events.get(timeout=READY_TIMEOUT_SECONDS)
        except queue.Empty:
            return f"no answer within {READY_TIMEOUT_SECONDS} s"
        if event is None:
            return f"the connection ended with exit {self.process.wait()}"
        return None if event["event"] == "ready" else str(event.get("reason"))

    def close(self) -> None:
        if self.process.stdin is not None:
            with suppress(OSError):
                self.process.stdin.close()
        try:
            self.process.wait(END_TIMEOUT_SECONDS)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()

    def next_event(self) -> dict | None:
        """The next event, or None once the host program ended. After the last step it only has to
        clean up, so a host that then stays silent is cut off."""
        try:
            return self.events.get(timeout=None if self.end is None else END_TIMEOUT_SECONDS)
        except queue.Empty:
            self.process.kill()
            return None

    def failure(self) -> str | None:
        """Waits for the end of the run. None when every step passed there."""
        error = None
        while (event := self.next_event()) is not None:
            if event["event"] == "step":
                self.write(f"==> {event['name']} on {self.host.name}\n".encode())
            elif event["event"] == "again":
                self.rerun_jobs = event["jobs"]
                self.write(
                    f"gate: the build of {event['step']} went over its memory limit on "
                    f"{self.host.name} with {event['before']} cargo jobs, it runs again with "
                    f"{event['jobs']}\n".encode()
                )
            elif event["event"] == "end":
                self.end = event
            elif event["event"] == "error":
                error = event["reason"]
        self.close()
        for reader in self.readers:
            reader.join(END_TIMEOUT_SECONDS)
        if error is not None:
            return f"{self.host.name} failed: {error}"
        if self.end is None or self.process.returncode:
            return f"lost {self.host.name}: ssh ended with exit {self.process.returncode}"
        if self.end["passed"]:
            return None
        if self.end["result"] == "oom-kill":
            return f"{self.end['step']} went over its memory limit on {self.host.name}"
        return (
            f"{self.end['step']} failed on {self.host.name} with exit {self.end['exit']}, "
            f"result {self.end['result']}"
        )

    def ended_there(self) -> bool:
        """Whether the host program came to its own end, so nothing of the step runs there."""
        return self.end is not None and self.process.returncode == 0

    def records(self) -> list[Record]:
        return [parse_record(line) for line in (self.end or {}).get("records", [])]


def claim(request: dict, hosts: list[Host], run: Run, claimed: list[Connection]) -> None:
    """Fills `claimed` with one connection for each host that takes the step."""
    host_request = {**request["host_request"], "silence_seconds": request["silence_seconds"]}
    for host in hosts:
        if len(claimed) == request["shards"]:
            return
        connection = Connection(host, run, host_request)
        claimed.append(connection)
        refusal = connection.refusal()
        if refusal is None:
            continue
        claimed.remove(connection)
        connection.close()
        print(f"gate: {host.name} does not take {request['step']}: {refusal}", flush=True)


def merged_records(step: str, shards: list[list[Record]]) -> list[Record]:
    """The records of all shards as if one run had written them. CountError when their tests do not
    add up to the whole list."""
    if len(shards) == 1:
        return shards[0]
    if not all(any(record.kind == "shard" for record in records) for records in shards):
        raise CountError(
            f"{step} does not say how many tests its shard ran; set gate.remote.{step}.shards to 1"
        )
    records = [record for shard in shards for record in shard]
    ran = gate_counts.merged(records, "shard")
    if len(ran) != 1:
        raise CountError(f"the shards of {step} listed different tests: {', '.join(ran)}")
    ((listed, number),) = ran.items()
    if not listed.startswith(f"of {number} "):
        raise CountError(f"the shards of {step} ran {number} {listed}")
    rest = [record for record in records if record.kind != "shard"]
    checked = any(record.kind == "checked" and record.number for record in rest)
    return [record for record in rest if not (checked and record.kind == "empty")]


def finish_counts(step: str, settings: str, records: list[Record], log_directory: Path) -> int:
    path = log_directory / COUNTS_DIRECTORY / step
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(f"{record.line()}\n" for record in records), encoding="utf-8")
    os.environ[COUNTS_VARIABLE] = str(path)
    return gate_counts.finish(step, settings)


def keep_alive(connections: list[Connection], seconds: float, parent: int) -> None:
    """Tells every host that the gate lives, and ends the process once the gate is gone."""
    while os.getppid() == parent:
        for connection in tuple(connections):
            connection.send(None)
        time.sleep(seconds)
    for connection in tuple(connections):
        connection.process.terminate()
    os._exit(1)


def watched(connections: list[Connection], silence: float, parent: int) -> None:
    beat = silence / BEATS_PER_SILENCE
    threading.Thread(target=keep_alive, args=(connections, beat, parent), daemon=True).start()


def host_from(entry: dict) -> Host:
    return Host(**{**entry, "path": tuple(entry["path"]), "slots": tuple(entry["slots"])})


def last_hosts_file(environment: Mapping[str, str], repository: str) -> Path:
    """Names the host that last ran each step of the repository, kept across gate runs."""
    return cache_root(environment).parent / "gate-remote-hosts" / f"{repository}.json"


def last_hosts(path: Path) -> dict[str, str]:
    try:
        found = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    return found if isinstance(found, dict) else {}


def last_host_first(hosts: list[Host], last: str | None) -> list[Host]:
    """The host that ran the step last goes first, so its kept build stays warm."""
    return sorted(hosts, key=lambda host: host.name != last)


def remember_host(path: Path, step: str, host: str) -> None:
    found = last_hosts(path)
    found[step] = host
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(found), encoding="utf-8")


def wait_for_ends(connections: list[Connection], ended: Path) -> list[str | None]:
    """The failure of each connection. Names each host in `ended` as soon as it is done."""
    names: list[str] = []
    lock = threading.Lock()

    def wait(connection: Connection) -> str | None:
        failure = connection.failure()
        if connection.ended_there():
            with lock:
                names.append(connection.host.name)
                ended.write_text(json.dumps(names), encoding="utf-8")
        return failure

    with ThreadPoolExecutor(max_workers=len(connections)) as pool:
        return list(pool.map(wait, connections))


def ask_hosts(path: Path, parent: int) -> int:
    """Whether a host would take the step now: 0 or NO_HOST_EXIT. A host that is asked runs nothing
    and is free again once the connection ends."""
    request = json.loads(path.read_text(encoding="utf-8"))
    connections: list[Connection] = []
    watched(connections, request["silence_seconds"], parent)
    hosts = [host_from(entry) for entry in request["hosts"]]
    claim({**request, "shards": 1}, hosts, Run(**request["run"]), connections)
    for connection in connections:
        connection.close()
    return 0 if connections else NO_HOST_EXIT


def host_answers(request: Path, ended: threading.Event) -> bool:
    """Runs `ask_hosts` in its own process, which ends early once the step has `ended` waiting."""
    process = start_process(
        [sys.executable, str(Path(__file__)), "ask", str(request)],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    while process.poll() is None:
        if ended.wait(ANSWER_POLL_SECONDS):
            process.terminate()
            process.wait()
            return False
    return process.returncode == 0


class HostQuestion:
    """Asks the hosts again and again while a step waits for cores here, until one is free or the
    step got its cores."""

    def __init__(
        self,
        ask: Callable[[], bool],
        tell: Callable[[], None],
        seconds: float,
        ended: threading.Event | None = None,
        pause: Callable[[float], bool] | None = None,
    ):
        self.ask = ask
        self.tell = tell
        self.seconds = seconds
        self.ended = ended or threading.Event()
        self.pause = pause or self.ended.wait
        self.free = threading.Event()

    def host_is_free(self) -> bool:
        return self.free.is_set()

    def ask_until_ended(self) -> None:
        while not self.pause(self.seconds):
            if self.ask():
                self.free.set()
                self.tell()
                return

    def __enter__(self) -> HostQuestion:
        self.thread = threading.Thread(target=self.ask_until_ended, daemon=True)
        self.thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self.ended.set()
        self.thread.join()


class NoQuestion(HostQuestion):
    """For a step that only starts here."""

    def __init__(self) -> None:
        super().__init__(lambda: False, lambda: None, 0)

    def __enter__(self) -> NoQuestion:
        return self

    def __exit__(self, *_: object) -> None:
        return


def host_question(
    request: Path, tell: Callable[[], None], environment: Mapping[str, str]
) -> HostQuestion:
    ended = threading.Event()
    seconds = float(environment.get(ASK_VARIABLE) or DEFAULT_ASK_SECONDS)
    return HostQuestion(lambda: host_answers(request, ended), tell, seconds, ended)


def run_request(path: Path, parent: int) -> int:
    request = json.loads(path.read_text(encoding="utf-8"))
    step, log_directory = request["step"], path.parents[1]
    hosts, run = [host_from(entry) for entry in request["hosts"]], Run(**request["run"])
    connections: list[Connection] = []
    watched(connections, request["silence_seconds"], parent)
    remembered = last_hosts_file(os.environ, run.repository)
    hosts = last_host_first(hosts, last_hosts(remembered).get(step))
    claim(request, hosts, run, connections)
    if not connections:
        return NO_HOST_EXIT
    remember_host(remembered, step, connections[0].host.name)
    names = [connection.host.name for connection in connections]
    claim_file(log_directory, step).write_text(json.dumps(names), encoding="utf-8")
    total = len(connections)
    for number, connection in enumerate(connections, start=1):
        shard = f"{number}/{total}" if total > 1 else None
        if shard:
            connection.prefix = f"[{connection.host.name} {shard}] ".encode()
        connection.send({"shard": shard})
    failures = [
        failure
        for failure in wait_for_ends(connections, ended_file(log_directory, step))
        if failure
    ]
    reruns = {one.host.name: one.rerun_jobs for one in connections if one.rerun_jobs}
    if reruns:
        reruns_file(log_directory, step).write_text(json.dumps(reruns), encoding="utf-8")
    if failures:
        print("\n".join(f"gate: {failure}" for failure in failures), flush=True)
        return 1
    if any(connection.end["no_store"] for connection in connections if connection.end):
        (log_directory / f"{step}{NO_STORE_SUFFIX}").touch()
    try:
        records = merged_records(step, [connection.records() for connection in connections])
        return finish_counts(step, request["settings"], records, log_directory)
    except CountError as error:
        print(f"gate: {error}", flush=True)
        return 1


class SlotReturns:
    """Gives the slot of each host back once no step of this run uses the host or can still go
    there. One thread of the gate decides that, and `return_rest` frees what is left at the end."""

    def __init__(self, remote: Remote, log_directory: Path):
        self.remote = remote
        self.log_directory = log_directory
        self.hosts = {host.name: host for host in remote.hosts if host.slots}
        self.sent: set[str] = set()
        self.stayed: set[str] = set()
        self.returns: dict[str, threading.Thread] = {}
        self.returned: set[str] = set()
        self.guard = threading.Lock()

    def goes_to_a_host(self, step: str) -> None:
        """The step asks the hosts for its run. A step that waited here first may use a host whose
        slot went back meanwhile, so that return has to end first and another one follows."""
        with self.guard:
            self.sent.add(step)
            if step not in self.stayed:
                return
            self.stayed.discard(step)
            for thread in self.returns.values():
                thread.join()
            self.returns.clear()
            self.returned.clear()

    def stays_here(self, step: str) -> None:
        with self.guard:
            self.stayed.add(step)

    def taken(self) -> set[str]:
        """The hosts that took a step and have slots."""
        steps = self.remote.steps
        names = {name for step in steps for name in claimed_hosts(self.log_directory, step)}
        return names & self.hosts.keys()

    def used_by(self, step: str, can_run: Callable[[str], bool]) -> set[str]:
        """The hosts whose slots the step needs now or may need later. A host that did not report
        its end may still run the step."""
        waiting = can_run(step)
        if step in self.stayed:
            return set()
        if step in self.sent:
            claimed = set(claimed_hosts(self.log_directory, step))
            ended = host_names(ended_file(self.log_directory, step))
            return claimed.difference(ended) if claimed else set(self.hosts)
        return set(self.hosts) if waiting else set()

    def return_unused(self, can_run: Callable[[str], bool]) -> None:
        """Starts the return of every slot this run is done with, without waiting for it."""
        with self.guard:
            candidates = self.taken() - self.returns.keys()
            if not candidates:
                return
            for step in self.remote.steps:
                candidates -= self.used_by(step, can_run)
            for name in sorted(candidates):
                thread = threading.Thread(target=self.give_back, args=(name,), daemon=True)
                self.returns[name] = thread
                thread.start()

    def return_rest(self) -> None:
        for thread in self.returns.values():
            thread.join()
        for name in sorted(self.taken() - self.returned):
            self.give_back(name)

    def give_back(self, name: str) -> None:
        host, run = self.hosts[name], self.remote.run
        stdin = f"{json.dumps({'host': host.request(), 'run': run.name})}\n".encode()
        try:
            checked(host_program(host, run, "release"), PREPARE_TIMEOUT_SECONDS, stdin=stdin)
        except RemoteError as error:
            print(f"gate: {name} keeps the slot of this run: {error}", flush=True)
        else:
            self.returned.add(name)


def locked_git_commits(git: Git) -> set[tuple[str, str]]:
    """The URL and commit of each git source in the Cargo.lock files of HEAD."""
    found = set()
    for path in (git("ls-files", "--", "Cargo.lock", "**/Cargo.lock") or "").splitlines():
        text = git("show", f"HEAD:{path}") or ""
        found.update(LOCKED_GIT_SOURCE.findall(text))
    return found


def cargo_database(cargo_home: Path, commit: str) -> Path | None:
    """The repository in cargo's git cache of this host that holds the commit."""
    for database in sorted(cargo_home.glob("git/db/*")):
        command = ["git", "-C", str(database), "cat-file", "-e", commit + "^{commit}"]
        if run_process(command, capture_output=True, check=False).returncode == 0:
            return database
    return None


def git_dependencies(
    git: Git, environment: Mapping[str, str]
) -> tuple[tuple[GitDependency, ...], list[str]]:
    """The git dependencies that go along with the commit, so a host builds them without
    credentials, and a line for each one it has to fetch itself."""
    cargo_home = Path(environment.get("CARGO_HOME") or Path.home() / ".cargo")
    found, lines = [], []
    for url, commit in sorted(locked_git_commits(git)):
        database = None if URL_PASSWORD.search(url) else cargo_database(cargo_home, commit)
        if database is None:
            lines.append(f"remote: hosts fetch {commit[:12]} themselves, {cargo_home} lacks it")
        else:
            found.append(GitDependency(url, commit, database))
    return tuple(found), lines


def commits(git: Git, base: str) -> dict[str, str]:
    """The commits a step needs on the other host: the tree, main and the base it compares with."""
    found = {
        "head": git("rev-parse", "HEAD"),
        "main": git("rev-parse", "--verify", "--quiet", "origin/main"),
        "base": git("rev-parse", "--verify", "--quiet", base + "^{commit}") if base else None,
    }
    return {name: commit for name, commit in found.items() if commit}


@dataclass(frozen=True)
class OpenRequest:
    """One gate run and what it knows."""

    settings: dict
    environment: Mapping[str, str]
    repository: Path
    gate: GateFacts
    admission: bool
    plan_only: bool
    emulator_steps: frozenset[str] = frozenset()


def left_here(step: RemoteStep, environment: Mapping[str, str]) -> str | None:
    """The line for a step that would run there without a setting it has here."""
    settings = {
        name for name in context_variables(environment) if not name.startswith(RUNNER_PREFIX)
    }
    unsent = sorted(settings - set(step.environment))
    if not unsent:
        return None
    return (
        f"remote: {step.name} stays here: gate.remote.{step.name}.environment does not name "
        f"{', '.join(unsent)}"
    )


def remote_mode(environment: Mapping[str, str]) -> str:
    """The offload switch from `BAUKIT_GATE_REMOTE`: auto (default), prefer, or off."""
    raw = environment.get(SWITCH_VARIABLE, "").strip()
    if not raw:
        return SWITCH_AUTO
    mode = raw.lower()
    if mode not in SWITCH_MODES:
        raise RemoteError(f"{SWITCH_VARIABLE} must be auto, prefer or off; got {raw!r}")
    return mode


def remote_switch_error(environment: Mapping[str, str]) -> str | None:
    """Why `BAUKIT_GATE_REMOTE` is invalid, or None when it is valid or unset."""
    try:
        remote_mode(environment)
    except RemoteError as error:
        return f"gate: {error}"
    return None


def usable_hosts(request: OpenRequest, git: Git) -> tuple[Host, ...]:
    """The hosts this run may use, or a RemoteError with the reason for none."""
    mode = remote_mode(request.environment)
    if mode == SWITCHED_OFF:
        raise RemoteError(f"{SWITCH_VARIABLE}={SWITCHED_OFF}")
    if not request.admission and mode != SWITCH_PREFER:
        raise RemoteError("admission is off, so nothing says that this host is busy")
    if reason := path_dependency_reason(request.settings) or dirty_reason(git):
        raise RemoteError(reason)
    return read_hosts(hosts_file(request.environment), request.repository)


def open_remote(
    request: OpenRequest, steps: list[str], git: Git, cache: ResultCache | None
) -> tuple[Remote, list[str]]:
    """Finds the hosts for `steps`, those without a pass in the cache. Adds the keys of the hosts'
    tool versions to the cache. Returns the lines for the plan as well."""
    named = remote_steps(request.settings)
    wanted = {name: named[name] for name in steps if name in named}
    if not wanted:
        return Remote(), []
    try:
        hosts = usable_hosts(request, git)
    except RemoteError as error:
        return Remote(), [f"remote: off ({error})"]
    prefer = remote_mode(request.environment) == SWITCH_PREFER
    stays = {
        name: left_here(
            step, step_environment(request.environment, emulators=name in request.emulator_steps)
        )
        for name, step in wanted.items()
    }
    lines = [line for line in stays.values() if line]
    leaving = {name: step for name, step in wanted.items() if stays[name] is None}
    if not leaving:
        return Remote(), lines
    listed = ", ".join(leaving)
    if request.plan_only:
        names = ", ".join(host.name for host in hosts)
        detail = (
            f"try {names} first ({SWITCH_VARIABLE}={SWITCH_PREFER})"
            if prefer
            else f"may run on {names}"
        )
        return Remote(), [*lines, f"remote: {listed} {detail}; --plan contacts no host"]
    found = commits(git, request.environment.get("BAUKIT_GATE_BASE", ""))
    name = run_name(request.environment["BAUKIT_GATE_RUN_ID"], time.time())
    sources, missing = git_dependencies(git, request.environment)
    dependencies = {source.key(): source.url for source in sources}
    run = Run(name, repo_id(git), found, dependencies)
    reached, unreachable = connect(hosts, run, probe_commands(request.settings), sources)
    lines += [*missing, *unreachable]
    for host, versions in reached.items():
        wrapper = versions.pop(RUSTC_WRAPPER_PROBE).partition(":")[2]
        if cache is not None:
            cache.add_host(host.name, leaving, versions, wrapper)
    if not reached:
        return Remote(), [*lines, "remote: no host answered; every step runs here"]
    names = ", ".join(host.name for host in reached)
    if prefer:
        lines.append(f"remote: {listed} try {names} first ({SWITCH_VARIABLE}={SWITCH_PREFER})")
    else:
        lines.append(f"remote: {listed} may run on {names} while this host is busy")
    return Remote(leaving, tuple(reached), run, request.gate, prefer=prefer), lines


def run_name(run_id: str, now: float) -> str:
    """Starts with the time, so a host can drop the commits and programs of old runs."""
    return f"{int(now)}-{run_id[:RUN_ID_LENGTH]}"


if __name__ == "__main__":
    action = {"ask": ask_hosts, "run": run_request}[sys.argv[1]]
    sys.exit(action(Path(sys.argv[2]).resolve(), os.getppid()))
