#!/usr/bin/env python3
"""Runs on another host for `gate_remote.py`, which sends this file over SSH for each gate run.

`gate_remote_host.py probe` and `gate_remote_host.py run` read one JSON request from stdin. Events
leave on stderr, one line each, behind EVENT_PREFIX. The output of a step goes to stdout.

`run` takes the locks of this host, reports `ready`, waits for a second line that names the shard,
checks the commit out and runs the steps in one systemd scope each. The gate sends a line every few
seconds. When they stop, or stdin closes, the gate, its host or the connection is gone, so this
program stops the scope, removes the containers the step started and ends.
"""

from __future__ import annotations

import contextlib
import fcntl
import hashlib
import io
import json
import os
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
from collections.abc import Iterator, Mapping
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from gate_disk import BYTES_PER_GB, checked_paths, docker_root, free_bytes, short_mounts
from process_runner import run_process, start_process

EVENT_PREFIX = "baukit-gate-remote: "
REF_ROOT = "refs/baukit-gate"
DEPENDENCY_DIRECTORY = "git-dependencies"
CACHES_DIRECTORY = "caches"
SHARED_CACHES_DIRECTORY = "shared-caches"
TEMPORARY_DIRECTORY = "tmp"
MUTANTS_TARGET_DIRECTORY = "mutants-target"
MUTANTS_TARGET_VARIABLE = "BAUKIT_MUTANTS_TARGET_DIR"
STAMP_FILE = ".stamp"
SCCACHE_CACHE_SIZE_DEFAULT = "10G"
CCACHE_MAXSIZE_DEFAULT = "5G"
SHARED_CACHE_LIMITS_GB = {
    "sccache": 10,
    "ccache": 5,
    "gradle-build-cache": 5,
}
SHARED_CACHE_VARIABLES = (
    "SCCACHE_DIR",
    "SCCACHE_CACHE_SIZE",
    "CCACHE_DIR",
    "CCACHE_MAXSIZE",
    "BAUKIT_QA_GRADLE_BUILD_CACHE",
)
SHARD_VARIABLE = "BAUKIT_GATE_SHARD"
PLAYWRIGHT_IMAGE_VARIABLE = "BAUKIT_PLAYWRIGHT_IMAGE"
MEMORY_VARIABLE = "BAUKIT_GATE_MEMORY_BYTES"
BYTES_PER_GIB = 1024 * 1024 * 1024
KEPT_VARIABLES = ("HOME", "USER", "LOGNAME", "SHELL", "LANG", "PATH", "DBUS_SESSION_BUS_ADDRESS")
REGULAR_FILE = "100"
SECONDS_PER_DAY = 86_400
POLL_SECONDS = 0.2
STOP_SECONDS = 20
SETTLE_SECONDS = 5
MAX_RUN_SECONDS = 4 * 3600
PROBE_TIMEOUT_SECONDS = 30
DOCKER_TIMEOUT_SECONDS = 30
CLEANUP_SECONDS = 90
KIB_PER_GIB = 1024 * 1024
MB_PER_GIB = 1024
CARGO_JOB_MEMORY_MB = 1536
CARGO_JOBS_VARIABLE = "CARGO_BUILD_JOBS"
LOST_SECONDS_VARIABLE = "BAUKIT_GATE_LOST_SECONDS"
CGROUPS = Path("/sys/fs/cgroup")
KILLED_FOR_MEMORY = "oom-kill"
BUILD_PROGRAMS = frozenset(
    {
        "cc",
        "cc1",
        "cc1plus",
        "clang",
        "clang++",
        "clippy-driver",
        "collect2",
        "g++",
        "gcc",
        "ld",
        "ld.bfd",
        "ld.gold",
        "ld.lld",
        "lld",
        "lto1",
        "mold",
        "rust-lld",
        "rustc",
    }
)
LOST_EXIT = 1
LOCK_FILE = "host.lock"
SLOT_OWNER_FILE = "owner"
SLOT_IDLE_SECONDS = 2 * 3600
UNFINISHED_FILE = "unfinished"
CLAIM_FILE = "containers-since"
USED_FILE = "last-used"
REMOVED_PREFIX = ".removed-"
CHECKOUT_LOCKS = ("index.lock", "HEAD.lock", "refs/remotes/origin/main.lock")
NO_STORE_SUFFIX = ".no-store"
TEST_LABEL = "dev.baukit.test"
COMPOSE_PROJECT = "com.docker.compose.project"


def emit(event: str, **details: object) -> None:
    line = f"{EVENT_PREFIX}{json.dumps({'event': event, **details})}\n"
    with contextlib.suppress(OSError):
        os.write(sys.stderr.fileno(), line.encode())


class Link:
    """The connection to the gate. `lost` is true once it closed or went silent."""

    def __init__(self, silence: float):
        self.silence = silence
        self.heard = time.monotonic()
        self.closed = threading.Event()
        self.lines: list[str] = []
        self.arrived = threading.Condition()
        for signum in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
            signal.signal(signum, lambda *_: self.closed.set())
        threading.Thread(target=self.listen, daemon=True).start()

    def listen(self) -> None:
        for line in sys.stdin:
            self.heard = time.monotonic()
            if line.strip():
                with self.arrived:
                    self.lines.append(line)
                    self.arrived.notify()
        self.closed.set()

    def lost(self) -> bool:
        return self.closed.is_set() or time.monotonic() - self.heard > self.silence

    def receive(self) -> dict | None:
        """The next request, or None once the gate is gone."""
        while True:
            with self.arrived:
                if self.lines or self.arrived.wait(POLL_SECONDS):
                    return json.loads(self.lines.pop(0))
            if self.lost():
                return None


def expanded(path: str) -> str:
    return str(Path(path).expanduser())


def environment(host: dict, trusted: Path) -> dict[str, str]:
    """The environment of every command: this host's basics and what its owner set for it."""
    kept = {
        name: value
        for name, value in os.environ.items()
        if name in KEPT_VARIABLES
        or name.startswith(("XDG_", "LC_"))
        or (name in SHARED_CACHE_VARIABLES and value)
    }
    kept.setdefault("DBUS_SESSION_BUS_ADDRESS", f"unix:path={kept['XDG_RUNTIME_DIR']}/bus")
    kept["PATH"] = os.pathsep.join([*map(expanded, host["path"]), kept.get("PATH", os.defpath)])
    if host.get("playwright_image"):
        kept[PLAYWRIGHT_IMAGE_VARIABLE] = "1"
    return {**kept, "MISE_TRUSTED_CONFIG_PATHS": str(trusted), **host["environment"]}


class Repository:
    def __init__(self, directory: Path):
        self.directory = directory
        self.checkout = directory / "checkout"
        self.unfinished = directory / UNFINISHED_FILE

    def git(self, *arguments: str, check: bool = True) -> str:
        command = ["git", "-C", str(self.checkout), *arguments]
        result = run_process(command, stdin=subprocess.DEVNULL, capture_output=True, text=True)
        if check and result.returncode:
            raise RuntimeError(f"{' '.join(command)}: {result.stderr.strip()}")
        return result.stdout.strip()

    def require_commit(self, run: str) -> None:
        """Raises when the checkout went away or forgot the run since the gate sent its commit."""
        self.git("rev-parse", "--verify", f"{REF_ROOT}/{run}/head" + "^{commit}")

    def check_out(self, run: str) -> None:
        """Puts the gate's commit into the kept checkout; ignored files such as target/ stay. The
        caller holds the lock of this host, so a lock of git is left from a program that died."""
        git_directory = self.checkout / ".git"
        for name in CHECKOUT_LOCKS:
            (git_directory / name).unlink(missing_ok=True)
        if self.unfinished.exists():
            # Without its index git writes every file again instead of trusting sizes and times.
            (git_directory / "index").unlink(missing_ok=True)
        self.unfinished.touch()
        commits = f"{REF_ROOT}/{run}"
        self.git("checkout", "--quiet", "--force", "--detach", f"{commits}/head")
        self.git("clean", "--quiet", "-ffd")
        main = self.git("rev-parse", "--verify", "--quiet", f"{commits}/main", check=False)
        if main:
            self.git("update-ref", "refs/remotes/origin/main", main)
        else:
            self.git("update-ref", "-d", "refs/remotes/origin/main")

    def finish(self) -> None:
        self.unfinished.unlink(missing_ok=True)

    def check_still_at(self, run: str) -> None:
        wanted = self.git("rev-parse", f"{REF_ROOT}/{run}/head")
        if (found := self.git("rev-parse", "HEAD")) != wanted:
            raise RuntimeError(f"the checkout moved from {wanted} to {found} during the step")

    def forget_old_runs(self, now: float) -> None:
        refs = self.git("for-each-ref", "--format=%(refname)", f"{REF_ROOT}/").splitlines()
        for ref in refs:
            if started_long_ago(ref[len(REF_ROOT) + 1 :], now):
                self.git("update-ref", "-d", ref)

    @contextlib.contextmanager
    def root_files(self, run: str) -> Iterator[Path]:
        """A folder with the commit's top-level files, which name the tool versions."""
        commit = f"{REF_ROOT}/{run}/head"
        listing = self.git("ls-tree", commit).splitlines()
        names = [line.partition("\t")[2] for line in listing if line.startswith(REGULAR_FILE)]
        command = ["git", "-C", str(self.checkout), "archive", "--format=tar", commit, "--", *names]
        archive = run_process(command, capture_output=True, check=True).stdout if names else b""
        with tempfile.TemporaryDirectory(prefix="baukit-gate-probe-") as work:
            if archive:
                with tarfile.open(fileobj=io.BytesIO(archive)) as files:
                    files.extractall(work, filter="data")
            yield Path(work)


def started_long_ago(run: str, now: float) -> bool:
    """Whether a run name, which starts with its epoch seconds, is older than a day."""
    started = run.partition("-")[0]
    return started.isdigit() and now - int(started) > SECONDS_PER_DAY


def forget_old_programs(root: Path, now: float) -> None:
    for program in root.glob("programs/*"):
        if started_long_ago(program.name, now):
            shutil.rmtree(program, ignore_errors=True)


def probe(request: dict, root: Path) -> int:
    host, repository = request["host"], Repository(root / request["repository"])
    now = time.time()
    forget_old_programs(root, now)
    repository.forget_old_runs(now)
    (repository.directory / USED_FILE).touch()
    with repository.root_files(request["run"]) as files:
        env = environment(host, files)

        def output(command: str) -> str:
            try:
                result = run_process(
                    ["sh", "-c", command],
                    cwd=files,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=PROBE_TIMEOUT_SECONDS,
                )
            except subprocess.TimeoutExpired:
                return "timeout"
            text = result.stdout.strip()
            return f"{result.returncode}:{text}" if text or not result.returncode else "absent"

        with ThreadPoolExecutor() as pool:
            versions = dict(
                zip(request["probes"], pool.map(output, request["probes"].values()), strict=True)
            )
    emit("probed", versions=versions)
    return 0


@contextlib.contextmanager
def host_lock(path: Path) -> Iterator[bool]:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            yield False
            return
        yield True


@contextlib.contextmanager
def host_locks(root: Path, shared: str) -> Iterator[bool]:
    """The lock of the kept checkouts below `root`, then the one this host shares with others."""
    paths = [root / LOCK_FILE, *([Path(expanded(shared))] if shared else [])]
    with contextlib.ExitStack() as held:
        yield all(
            held.enter_context(host_lock(path))
            for path in dict.fromkeys(path.resolve() for path in paths)
        )


def take_slot(slot: Path, owner: str, family: str) -> bool:
    slot.parent.mkdir(parents=True, exist_ok=True)
    try:
        slot.mkdir()
    except FileExistsError:
        if not (owns_slot(slot, owner) or left_behind(slot, family)):
            return False
    started = time.strftime("%Y-%m-%dT%H:%M:%S%z")
    (slot / SLOT_OWNER_FILE).write_text(f"{owner}\n{started}\n", encoding="utf-8")
    return True


def owns_slot(slot: Path, owner: str) -> bool:
    try:
        return (slot / SLOT_OWNER_FILE).read_text(encoding="utf-8").startswith(f"{owner}\n")
    except OSError:
        return False


def left_behind(slot: Path, family: str) -> bool:
    """Whether a host program of `root` that died holds the slot, or a gate run that kept it
    between its steps and stayed idle too long, so it died without giving the slot back. The
    caller holds the lock of `root`."""
    owner = slot / SLOT_OWNER_FILE
    try:
        first = owner.read_text(encoding="utf-8").partition("\n")[0]
        idle = time.time() - owner.stat().st_mtime
    except OSError:
        return False
    return first == family or (first.startswith(f"{family} for run ") and idle > SLOT_IDLE_SECONDS)


class HostSlot:
    """One of the folders that programs on this host create before a heavy run. A gate run keeps
    it from its first step on this host until it gives it back after its last one."""

    def __init__(self, slots: list[str], root: Path, run: str):
        self.paths = [Path(expanded(slot)) for slot in slots]
        self.family = f"baukit gate: remote steps in {root}"
        self.owner = f"{self.family} for run {run}"

    def take(self) -> bool:
        return not self.paths or any(
            take_slot(path, self.owner, self.family) for path in self.paths
        )

    def keep(self) -> None:
        """Starts the idle time of the slot anew, at the end of a step."""
        for path in self.paths:
            if owns_slot(path, self.owner):
                (path / SLOT_OWNER_FILE).touch()

    def give_back(self) -> None:
        for path in self.paths:
            if owns_slot(path, self.owner):
                (path / SLOT_OWNER_FILE).unlink()
                with contextlib.suppress(OSError):
                    path.rmdir()


def available_gib() -> float:
    for line in Path("/proc/meminfo").read_text(encoding="utf-8").splitlines():
        if line.startswith("MemAvailable:"):
            return int(line.split()[1]) / KIB_PER_GIB
    return 0


def systemctl(*arguments: str) -> str:
    command = ["systemctl", "--user", *arguments]
    return run_process(command, stdin=subprocess.DEVNULL, capture_output=True, text=True).stdout


def stop_units(pattern: str) -> None:
    listing = systemctl("list-units", "--all", "--plain", "--no-legend", pattern)
    for unit in [line.split()[0] for line in listing.splitlines() if line.strip()]:
        systemctl("stop", unit)
        systemctl("reset-failed", unit)


def unit_result(unit: str) -> str:
    """How the unit ended. systemd learns of an out-of-memory kill after the process ended."""
    deadline = time.monotonic() + SETTLE_SECONDS
    while True:
        lines = systemctl("show", "--property=ActiveState,Result", unit).splitlines()
        state = dict(line.split("=", 1) for line in lines)
        ended = state["ActiveState"] in ("inactive", "failed")
        if ended or time.monotonic() > deadline:
            return state["Result"]
        time.sleep(POLL_SECONDS)


class Docker:
    """The docker command of this host. A call that fails leaves a line in `failures`. Once a call
    got no answer in time, `hangs` is true and no other call starts."""

    def __init__(self, env: dict[str, str]):
        self.env = env
        self.program = shutil.which("docker", path=env["PATH"])
        self.deadline = float("inf")
        self.failures: list[str] = []
        self.hangs = False

    def __call__(self, *arguments: str) -> str:
        if self.program is None or self.hangs:
            return ""
        command = f"docker {' '.join(arguments)}"
        seconds = max(0.0, min(DOCKER_TIMEOUT_SECONDS, self.deadline - time.monotonic()))
        try:
            result = run_process(
                [self.program, *arguments],
                env=self.env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=seconds,
            )
        except subprocess.TimeoutExpired:
            self.hangs = True
            self.failures.append(f"{command}: no answer within {seconds:.0f} s")
            return ""
        if result.returncode == 0:
            return result.stdout
        if "no such" not in result.stderr.lower():
            self.failures.append(f"{command}: {result.stderr.strip()}")
        return ""


class Containers:
    """Removes the containers a step left behind. They run outside its scope. A file holds the time
    of the claim until that worked, so a later run finds what a host program that died left."""

    def __init__(self, directory: Path, env: dict[str, str]):
        self.checkout = directory / "checkout"
        self.claimed = directory / CLAIM_FILE
        self.docker = Docker(env)
        self.since = 0

    def claim(self) -> None:
        if not self.claimed.exists():
            self.claimed.touch()

    def inside(self, path: str) -> bool:
        return Path(path).is_relative_to(self.checkout)

    def abandoned_fixture(self, labels: dict[str, str]) -> bool:
        started = labels.get(f"{TEST_LABEL}.started-at", "")
        return (
            labels.get(TEST_LABEL) == "true"
            and labels.get(f"{TEST_LABEL}.host")
            == Path("/proc/sys/kernel/hostname").read_text(encoding="utf-8").strip()
            and labels.get(f"{TEST_LABEL}.pid-ns") == os.readlink("/proc/self/ns/pid")
            and started.isdigit()
            and int(started) >= self.since
            and not Path("/proc", labels.get(f"{TEST_LABEL}.pid", "self")).exists()
        )

    def left_behind(self, container: dict) -> bool:
        labels = container["Config"]["Labels"] or {}
        binds = [mount["Source"] for mount in container["Mounts"] if mount["Type"] == "bind"]
        return (
            self.abandoned_fixture(labels)
            or self.inside(labels.get(f"{COMPOSE_PROJECT}.working_dir", "/"))
            or any(map(self.inside, binds))
        )

    def remove(self) -> None:
        self.since = int(self.claimed.stat().st_mtime)
        self.docker.deadline = time.monotonic() + CLEANUP_SECONDS
        self.remove_left()
        if not self.docker.failures:
            self.claimed.unlink()
        with contextlib.suppress(OSError):
            for failure in self.docker.failures:
                print(f"gate: containers may stay on this host: {failure}", flush=True)

    def remove_left(self) -> None:
        ids = self.docker("ps", "--all", "--quiet").split()
        found = [json.loads(self.docker("inspect", one) or "[]") for one in ids]
        left = [container for group in found for container in group if self.left_behind(container)]
        for container in left:
            self.docker("rm", "--force", "--volumes", container["Id"])
        projects = {(c["Config"]["Labels"] or {}).get(COMPOSE_PROJECT) for c in left} - {None}
        for project in projects:
            for kind in ("network", "volume"):
                label = f"label={COMPOSE_PROJECT}={project}"
                for one in self.docker(kind, "ls", "--quiet", "--filter", label).split():
                    self.docker(kind, "rm", one)


def remove_abandoned_containers(root: Path, env: dict[str, str]) -> None:
    """Removes what the runs of every product left whose host program died."""
    for claimed in root.glob(f"*/{CLAIM_FILE}"):
        containers = Containers(claimed.parent, env)
        containers.remove()
        if containers.docker.hangs:
            raise RuntimeError("docker does not answer")


def shared_cache_defaults(root: Path) -> dict[str, str]:
    """Default host-wide tool cache locations and size caps below `root`."""
    shared = root / SHARED_CACHES_DIRECTORY
    return {
        "SCCACHE_DIR": str(shared / "sccache"),
        "SCCACHE_CACHE_SIZE": SCCACHE_CACHE_SIZE_DEFAULT,
        "CCACHE_DIR": str(shared / "ccache"),
        "CCACHE_MAXSIZE": CCACHE_MAXSIZE_DEFAULT,
        "BAUKIT_QA_GRADLE_BUILD_CACHE": str(shared / "gradle-build-cache"),
    }


def remove_tree(path: Path, parent: Path | None = None) -> None:
    """Moves `path` aside atomically under `parent` and deletes it."""
    removed = Path(tempfile.mkdtemp(prefix=REMOVED_PREFIX, dir=parent or path.parent))
    path.rename(removed / path.name)
    shutil.rmtree(removed, ignore_errors=True)


def clean_removed(directory: Path) -> None:
    if not directory.is_dir():
        return
    for left in directory.glob(f"{REMOVED_PREFIX}*"):
        shutil.rmtree(left, ignore_errors=True)


def empty_temporary_directory(root: Path) -> None:
    """Gives the next step an empty `TMPDIR`. A container can write files there that belong to
    another user. This program can move them aside but not delete them, so it names them."""
    temporary = root / TEMPORARY_DIRECTORY
    if temporary.exists():
        remove_tree(temporary)
    temporary.mkdir()
    clean_removed(root)
    with contextlib.suppress(OSError):
        for left in root.glob(f"{REMOVED_PREFIX}*"):
            print(f"gate: delete {left} on this host by hand, the gate may not", flush=True)


def directory_bytes(path: Path) -> int:
    total = 0
    for root_dir, _, files in os.walk(path):
        for name in files:
            with contextlib.suppress(OSError):
                total += os.lstat(os.path.join(root_dir, name)).st_size
    return total


def rustc_version(checkout: Path, env: Mapping[str, str]) -> str:
    if shutil.which("rustc", path=env.get("PATH")) is None:
        return "absent"
    try:
        result = run_process(
            ["rustc", "-vV"],
            cwd=checkout,
            env=dict(env),
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=PROBE_TIMEOUT_SECONDS,
        )
    except (OSError, subprocess.TimeoutExpired):
        return "absent"
    return result.stdout.strip() if result.returncode == 0 else "absent"


def cargo_lock_hashes(checkout: Path) -> dict[str, str]:
    """SHA-256 of every tracked Cargo.lock in `checkout`, or top-level lockfiles without git."""
    files: list[str] = []
    if (checkout / ".git").exists():
        result = run_process(
            ["git", "-C", str(checkout), "ls-files", "--", "Cargo.lock", "**/Cargo.lock"],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            check=False,
        )
        if result.returncode == 0:
            files = sorted(line for line in result.stdout.splitlines() if line)
    if not files:
        files = sorted(
            path.relative_to(checkout).as_posix()
            for pattern in ("Cargo.lock", "*/Cargo.lock")
            for path in checkout.glob(pattern)
            if path.is_file()
        )
    return {
        relative: hashlib.sha256((checkout / relative).read_bytes()).hexdigest()
        for relative in files
        if (checkout / relative).is_file()
    }


def target_stamp(checkout: Path, env: Mapping[str, str]) -> str:
    payload = {"locks": cargo_lock_hashes(checkout), "rustc": rustc_version(checkout, env)}
    return json.dumps(payload, sort_keys=True) + "\n"


def prepare_stamped_target(target: Path, stamp: str) -> bool:
    """Ensures `target` matches `stamp`, clearing an outdated directory safely.

    Returns True when an existing directory was invalidated.
    """
    clean_removed(target.parent)
    stamp_file = target / STAMP_FILE
    current = None
    with contextlib.suppress(OSError):
        current = stamp_file.read_text(encoding="utf-8")
    if current == stamp:
        return False
    invalidated = target.exists()
    if invalidated:
        remove_tree(target, target.parent)
    target.mkdir(parents=True, exist_ok=True)
    stamp_file.write_text(stamp, encoding="utf-8")
    return invalidated


def prepare_caches(root: Path, directory: Path, checkout: Path, env: Mapping[str, str]) -> None:
    """Prepares warm per-product and shared host caches outside `checkout`."""
    (directory / USED_FILE).touch()
    managed = directory / CACHES_DIRECTORY / MUTANTS_TARGET_DIRECTORY
    if env.get(MUTANTS_TARGET_VARIABLE) == str(managed):
        prepare_stamped_target(managed, target_stamp(checkout, env))
    defaults = shared_cache_defaults(root)
    for variable in ("SCCACHE_DIR", "CCACHE_DIR", "BAUKIT_QA_GRADLE_BUILD_CACHE"):
        if env.get(variable) == defaults[variable]:
            Path(defaults[variable]).mkdir(parents=True, exist_ok=True)


def prune_oversized_shared_caches(
    root: Path, limits_gb: Mapping[str, int] = SHARED_CACHE_LIMITS_GB
) -> None:
    shared = root / SHARED_CACHES_DIRECTORY
    clean_removed(shared)
    for name, limit_gb in limits_gb.items():
        cache = shared / name
        if cache.is_dir() and directory_bytes(cache) > limit_gb * BYTES_PER_GB:
            print(f"gate: pruning oversized shared cache {cache} on this host", flush=True)
            remove_tree(cache, shared)


def prune_stale_checkouts(
    root: Path,
    floor_gb: int,
    link: Link,
    used: list[tuple[float, Path]],
    active_repository: str | None,
) -> None:
    for last, directory in used:
        if directory.name == active_repository:
            continue
        recent = time.time() - last < SECONDS_PER_DAY
        if recent or link.lost() or not short_mounts([root], floor_gb, free_bytes):
            return
        print(f"gate: removing the unused checkout {directory} on this host", flush=True)
        remove_tree(directory, root)


def prune_product_caches(
    root: Path,
    floor_gb: int,
    link: Link,
    used: list[tuple[float, Path]],
    active_repository: str | None,
) -> None:
    for _, directory in used:
        if directory.name == active_repository or not directory.exists():
            continue
        caches = directory / CACHES_DIRECTORY
        if not caches.is_dir():
            continue
        if link.lost() or not short_mounts([root], floor_gb, free_bytes):
            return
        print(f"gate: removing cached artifacts {caches} on this host", flush=True)
        remove_tree(caches, directory)


def prune_shared_caches(root: Path, floor_gb: int, link: Link) -> None:
    shared = root / SHARED_CACHES_DIRECTORY
    if not shared.is_dir():
        return
    entries = [
        path
        for path in shared.iterdir()
        if path.is_dir() and not path.name.startswith(REMOVED_PREFIX)
    ]
    for cache in sorted(entries, key=directory_bytes, reverse=True):
        if link.lost() or not short_mounts([root], floor_gb, free_bytes):
            return
        print(f"gate: removing shared cache {cache} on this host", flush=True)
        remove_tree(cache, shared)


def remove_unused_checkouts(
    root: Path, floor_gb: int, link: Link, active_repository: str | None = None
) -> None:
    """Frees disk below `root` until above `floor_gb`, never removing `active_repository`."""
    clean_removed(root)
    for caches in root.glob(f"*/{CACHES_DIRECTORY}"):
        clean_removed(caches)
    prune_oversized_shared_caches(root)
    if floor_gb <= 0 or link.lost() or not short_mounts([root], floor_gb, free_bytes):
        return
    used = sorted((file.stat().st_mtime, file.parent) for file in root.glob(f"*/{USED_FILE}"))
    prune_stale_checkouts(root, floor_gb, link, used, active_repository)
    if link.lost() or not short_mounts([root], floor_gb, free_bytes):
        return
    prune_product_caches(root, floor_gb, link, used, active_repository)
    if link.lost() or not short_mounts([root], floor_gb, free_bytes):
        return
    prune_shared_caches(root, floor_gb, link)


def disk_shortage(
    root: Path,
    floor_gb: int,
    env: dict[str, str],
    link: Link,
    active_repository: str | None = None,
) -> str | None:
    """Why the step would run out of disk here. The floor is the one the gate has for its host."""
    if floor_gb <= 0:
        return None
    docker = Docker(env)
    paths = checked_paths(root, docker_root(lambda command: docker(*command[1:])))
    if docker.hangs:
        return "docker does not answer"
    remove_unused_checkouts(root, floor_gb, link, active_repository)
    short = [
        f"{mount.path} has {mount.free_bytes / BYTES_PER_GB:.1f} GB free"
        for mount in short_mounts(paths, floor_gb, free_bytes)
    ]
    return f"{', '.join(short)}, below the {floor_gb} GB floor" if short else None


def worker_variables(request: dict) -> dict[str, str]:
    """The gate's worker variables for this host's cores and the memory limit of the step."""
    memory_mb = request["memory_gib"] * MB_PER_GIB
    cores = min(os.cpu_count() or 1, memory_mb // max(1, request["worker_memory_mb"]))
    cores = max(1, min(cores, request.get("max_workers") or cores))
    return {
        name: str(min(worker_count(name, cores, memory_mb), limit or cores))
        for name, limit in request["workers"].items()
    }


def worker_count(name: str, cores: int, memory_mb: int) -> int:
    """Linking test binaries takes more memory than running a test, so each cargo job gets
    CARGO_JOB_MEMORY_MB of the step's limit."""
    if name != CARGO_JOBS_VARIABLE:
        return cores
    return max(1, min(cores, memory_mb // CARGO_JOB_MEMORY_MB))


def dependency_variables(directory: Path, dependencies: dict[str, str]) -> dict[str, str]:
    """Points git at the repositories that the gate pushed for each git dependency, and has cargo
    fetch with git, because its own fetcher reads no `insteadOf` from the environment."""
    if not dependencies:
        return {}
    variables = {"CARGO_NET_GIT_FETCH_WITH_CLI": "true", "GIT_CONFIG_COUNT": str(len(dependencies))}
    for number, (key, url) in enumerate(sorted(dependencies.items())):
        repository = directory / DEPENDENCY_DIRECTORY / f"{key}.git"
        variables[f"GIT_CONFIG_KEY_{number}"] = f"url.{repository}.insteadOf"
        variables[f"GIT_CONFIG_VALUE_{number}"] = url
    return variables


class LargestProcess:
    """The program with the most memory in a scope, as it was before the kernel killed one there."""

    def __init__(self, unit: str):
        self.unit = unit
        self.cgroup: Path | None = None
        self.program: str | None = None

    def look(self) -> None:
        if self.cgroup is None:
            path = systemctl("show", "--property=ControlGroup", "--value", self.unit).strip("/\n")
            self.cgroup = CGROUPS / path if path else None
        if self.cgroup is None:
            return
        with contextlib.suppress(OSError):
            pids = (self.cgroup / "cgroup.procs").read_text(encoding="utf-8").split()
            program = max(filter(None, map(resident_program, pids)), default=(0, None))[1]
            events = (self.cgroup / "memory.events").read_text(encoding="utf-8").splitlines()
            if "oom_kill 0" in events:
                self.program = program


def resident_program(pid: str) -> tuple[int, str] | None:
    """The resident pages and the name of a process, None when it ended."""
    try:
        pages = (Path("/proc") / pid / "statm").read_text(encoding="utf-8").split()[1]
        return int(pages), (Path("/proc") / pid / "comm").read_text(encoding="utf-8").strip()
    except (OSError, IndexError):
        return None


class StepRun:
    def __init__(self, request: dict, root: Path, link: Link, unit: str):
        self.request = request
        self.root = root
        self.link = link
        self.unit = unit
        self.directory = root / request["repository"]
        self.repository = Repository(self.directory)
        self.log_directory = self.directory / "gate"
        self.begun: dict[str, float] = {}
        self.largest: str | None = None
        mutants_target = self.directory / CACHES_DIRECTORY / MUTANTS_TARGET_DIRECTORY
        self.env = {
            **shared_cache_defaults(root),
            MUTANTS_TARGET_VARIABLE: str(mutants_target),
            "TMPDIR": str(root / TEMPORARY_DIRECTORY),
            **environment(request["host"], self.repository.checkout),
            **dependency_variables(self.directory, request.get("git_dependencies", {})),
            **worker_variables(request),
            **request["environment"],
            "BAUKIT_GATE_LOG_DIR": str(self.log_directory),
            MEMORY_VARIABLE: str(int(request["memory_gib"] * BYTES_PER_GIB)),
        }

    def seconds_since_begin(self, name: str) -> int:
        """Since the first start of the step, so a build that runs again has only the rest."""
        return int(time.monotonic() - self.begun.setdefault(name, time.monotonic()))

    def scope(self, name: str) -> list[str]:
        seconds = max(1, MAX_RUN_SECONDS - self.seconds_since_begin(name))
        return [
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            f"--slice={self.request['host']['slice']}",
            f"--unit={self.unit}-{name}",
            f"--property=MemoryMax={self.request['memory_gib']}G",
            "--property=MemorySwapMax=0",
            "--property=OOMPolicy=kill",
            f"--property=TimeoutStopSec={STOP_SECONDS}",
            f"--property=RuntimeMaxSec={seconds}",
            "--",
        ]

    def run_step(self, name: str) -> tuple[int | None, str]:
        """The exit code of one step, None when the gate went away, and systemd's result."""
        if self.link.lost():
            return None, "lost"
        unit = f"{self.unit}-{name}.scope"
        largest = LargestProcess(unit)
        process = start_process(
            [*self.scope(name), *self.request["script"], "--step", name],
            cwd=self.repository.checkout,
            env={**self.env, LOST_SECONDS_VARIABLE: str(self.seconds_since_begin(name))},
            stdin=subprocess.DEVNULL,
            stderr=subprocess.STDOUT,
        )
        lost = False
        while process.poll() is None:
            if self.link.lost():
                lost = True
                # systemd lists a new scope a moment after its start, so one stop may miss it.
                stop_units(unit)
            largest.look()
            time.sleep(POLL_SECONDS)
        self.largest = largest.program
        result = "lost" if lost else unit_result(unit)
        stop_units(unit)
        return None if lost else process.returncode, result

    def fewer_jobs(self, name: str, result: str) -> int | None:
        """How many cargo jobs a build gets that the kernel killed for its memory. None when the
        step fails: a test needed the memory, nobody knows what did, or no job or time is left."""
        jobs = int(self.env.get(CARGO_JOBS_VARIABLE) or 1)
        killed_build = result == KILLED_FOR_MEMORY and self.largest in BUILD_PROGRAMS
        if not killed_build or jobs == 1 or self.seconds_since_begin(name) >= MAX_RUN_SECONDS:
            return None
        return jobs // 2

    def records(self, name: str) -> list[str]:
        try:
            text = (self.log_directory / "counts" / name).read_text(encoding="utf-8")
        except FileNotFoundError:
            return []
        return [line for line in text.splitlines() if line.strip()]

    def run(self, shard: str | None) -> int | None:
        """The exit code of this program, or None when the steps start over with fewer jobs."""
        if shard is not None:
            self.env[SHARD_VARIABLE] = shard
        self.repository.check_out(self.request["run"])
        prepare_caches(self.root, self.directory, self.repository.checkout, self.env)
        shutil.rmtree(self.log_directory, ignore_errors=True)
        self.log_directory.mkdir()
        steps = self.request["steps"]
        for name in steps:
            emit("step", name=name)
            code, result = self.run_step(name)
            if code is None:
                return LOST_EXIT
            if jobs := self.fewer_jobs(name, result):
                before, self.env[CARGO_JOBS_VARIABLE] = self.env[CARGO_JOBS_VARIABLE], str(jobs)
                emit("again", step=name, jobs=jobs, before=int(before))
                return None
            if code or result != "success":
                emit("end", passed=False, step=name, exit=code, result=result)
                return 0
        self.repository.check_still_at(self.request["run"])
        last = steps[-1]
        emit(
            "end",
            passed=True,
            step=last,
            exit=0,
            result="success",
            records=self.records(last),
            no_store=(self.log_directory / f"{last}{NO_STORE_SUFFIX}").exists(),
        )
        return 0


def refusal(request: dict, root: Path, env: dict[str, str], link: Link) -> str | None:
    """Why this host does not take the step although its locks are free."""
    free = available_gib()
    limit, reserve = request["memory_gib"], request["host"]["reserve_gib"]
    if free < limit + reserve:
        kept = f" and {reserve} GiB must stay free" if reserve else ""
        return f"{free:.1f} GiB free, the step may take {limit} GiB{kept}"
    remove_abandoned_containers(root, env)
    empty_temporary_directory(root)
    return disk_shortage(root, request["disk_floor_gb"], env, link, request["repository"])


def run(request: dict, root: Path, link: Link) -> int:
    host = request["host"]
    with host_locks(root, host["lock"]) as held:
        if not held:
            emit("busy", reason="another step runs there")
            return 0
        return run_claimed(request, root, link)


def run_claimed(request: dict, root: Path, link: Link) -> int:
    unit = f"baukit-gate-{hashlib.sha256(str(root).encode()).hexdigest()[:8]}"
    stop_units(f"{unit}-*.scope")
    step_run = StepRun(request, root, link, unit)
    if reason := refusal(request, root, step_run.env, link):
        emit("busy", reason=reason)
        return 0
    slot = HostSlot(request["host"]["slots"], root, request["run"])
    if not slot.take():
        emit("busy", reason="all its slots are taken")
        return 0
    lost = True
    try:
        code = run_started(request, step_run, link)
        lost = code == LOST_EXIT
        return code
    finally:
        if lost:
            slot.give_back()
        else:
            slot.keep()


def run_started(request: dict, step_run: StepRun, link: Link) -> int:
    step_run.repository.require_commit(request["run"])
    emit("ready")
    start = link.receive()
    if start is None:
        return LOST_EXIT
    while (code := run_once(step_run, start["shard"])) is None:
        pass
    return code


def run_once(step_run: StepRun, shard: str | None) -> int | None:
    """Runs the steps in a clean checkout and leaves nothing but the build and the caches."""
    containers = Containers(step_run.directory, step_run.env)
    containers.claim()
    try:
        code = step_run.run(shard)
        step_run.repository.finish()
    finally:
        containers.remove()
        empty_temporary_directory(step_run.root)
    if code is None and containers.docker.failures:
        raise RuntimeError("a killed build cannot run again beside containers that stay")
    return code


def main(argv: list[str]) -> int:
    action, root = argv[0], Path(argv[1]).resolve()
    os.environ.setdefault("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
    first = json.loads(sys.stdin.readline())
    try:
        if action == "probe":
            return probe(first, root)
        if action == "release":
            HostSlot(first["host"]["slots"], root, first["run"]).give_back()
            return 0
        return run(first, root, Link(first["silence_seconds"]))
    except (RuntimeError, OSError, subprocess.SubprocessError) as error:
        emit("error", reason=str(error))
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
