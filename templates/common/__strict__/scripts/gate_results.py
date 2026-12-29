"""Remember passed gate steps by their inputs, so a re-run can skip them.

A step's key hashes its name, a format version, the gate machinery (settings file,
step script, this directory's Python modules), the `BAUKIT_*` variables outside
`CONTEXT_EXCLUDED` and `SCOPE_VARIABLES`, the output of the host tool probes the step
uses, the name and version of the rustc wrapper for a step that probes rustc or cargo,
and the sorted (path, blob id) pairs of its inputs. The inputs are every tracked file
that `--affected` would send to the step, as gate.py's `select_path` decides it:
files whose `[quality.affected]` globs name one of its tokens, and files that turn
`--affected` into a full gate (a shared glob no narrower affected glob claims, or no
affected glob at all). Steps of mode `always` or `affected` take the whole tracked tree,
and only they see a docs_only file. The inputs come from the step's globs over the whole
tree, not from the changed files, so a full run and an affected run on the same commit
give a step the same key, and a pass in one counts for the other.

A step that starts the product (`started_products`) reads code of other lanes than the ones that
select it. Its inputs are every file that selects any lane, except the lanes it does not start and
the files whose replacing glob names every step that reads them.

A step can name the files it reads (`StepReads`, for `images` in gate_images.py). Its inputs are
then those files, the ones whose globs name the step and the ones that force a full gate, whatever
its mode, and its key holds only the scope variables it reads.
`contract-breaking` compares with the last release, so its key holds the newest `v*` tag.

A pass whose counts name another step in `covered_by` says that step did the work. It counts only
while the cached pass of that step, with its `covered` tests, counts too.

A scoped step narrows its own work in an affected run (a package subset, tests changed
since the base), so its key also holds the run scope: mode, tokens, Rust packages and
the resolved base. `DEFAULT_SCOPED` plus `[quality.cache] scoped` name those steps.

Only passes are stored, one JSON file per entry under
`$XDG_CACHE_HOME/baukit/gate-results/<repo id>/`, and only from a clean tree whose
HEAD did not move during the run. Passes do not expire: the probes in
`[quality.cache.probes]` (default `DEFAULT_PROBES`) put host tool versions in the key,
and `[quality.cache.step_probes]` narrows a step to the probes it runs. A probe listed
in `[quality.cache] opt_in_probes` enters only the keys of the steps whose step_probes
name it, so a step that reads something outside the tree, such as the previous release
tag, keys on it without changing any other step's key. `[quality.cache] never` lists
steps whose outside data changes with no local signal, such as advisory feeds. A step that ran on
other hosts has a key with their tool versions, and its entry names them. The cache is off with
`--no-cache`, when `CI` is set, or with `BAUKIT_GATE_CACHE=off`.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import tempfile
import time
from collections.abc import Callable, Iterable, Mapping
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, dataclass, field
from pathlib import Path

from gate_compiler import wrapper_identity
from gate_counts import COUNTS_VARIABLE, StepCounts
from process_runner import run_process

FORMAT_VERSION = "3"
SECONDS_PER_MINUTE = 60
SECONDS_PER_HOUR = 3600
SECONDS_PER_DAY = 86400
SHORT_SHA = 7
REPO_ID_LENGTH = 16
CACHE_SWITCH = "BAUKIT_GATE_CACHE"
EVERY_CHANGE_MODES = frozenset({"always", "affected"})
CONTEXT_PREFIX = "BAUKIT_"
BASE_VARIABLE = "BAUKIT_GATE_BASE"
SCOPE_VARIABLES = frozenset(
    {"BAUKIT_GATE_MODE", BASE_VARIABLE, "BAUKIT_GATE_TOKENS", "BAUKIT_GATE_RUST_PACKAGES"}
)
DEFAULT_SCOPED = frozenset(
    {
        "rust-tests",
        "images",
        "kani",
        "web-unit",
        "playwright",
        "webkit-repeats",
        "mobile-unit",
        "openapi",
        "migrations",
        "mutants",
        "proof-mutants",
        "ts-duplicates",
    }
)
DEFAULT_PROBES = {
    "python": "python3 --version",
    "rustc": "rustc -vV",
    "cargo": "cargo -vV",
    "rustc-nightly": "rustc +nightly -vV",
    "node": "node --version",
    "corepack": "corepack --version",
    "docker": "docker version",
    "android-sdk": (
        'sdk="${ANDROID_HOME:-$HOME/Android/Sdk}"; ls "$sdk/build-tools" "$sdk"/system-images/*/*'
    ),
}
WEB_TOKENS = frozenset({"web", "web-e2e", "playwright"})
MOBILE_TOKENS = frozenset({"mobile", "android-build", "android-boot", "android-e2e"})
DEPLOY_TOKENS = frozenset({"images", "deploy-values", "deploy-config"})
RELEASE_STEPS = frozenset({"contract-breaking"})
RUST_PROBES = frozenset({"rustc", "cargo", "rustc-nightly"})
PROBE_TIMEOUT_SECONDS = 30
PROBE_WORKERS = 8
ABSENT = "absent"
CONTEXT_EXCLUDED = frozenset(
    {
        CACHE_SWITCH,
        COUNTS_VARIABLE,
        "BAUKIT_GATE_LOG_DIR",
        "BAUKIT_GATE_REQUESTED_AT",
        "BAUKIT_GATE_STEPS",
        "BAUKIT_GATE_CORES",
        "BAUKIT_GATE_WORKERS",
        "BAUKIT_GATE_WORKER_MEMORY_MB",
        "BAUKIT_GATE_DISK_FLOOR_GB",
        "BAUKIT_GATE_LOCK_DIR",
        "BAUKIT_GATE_CORE_POOL",
        "BAUKIT_GATE_EMULATOR_CORES",
        "BAUKIT_HEAVY_SLOT_DIR",
        "BAUKIT_GATE_HOST_PROC",
        "BAUKIT_GATE_HOST_SAMPLE_SECONDS",
        "BAUKIT_QA_GRADLE_WORKERS",
        "BAUKIT_QA_NATIVE_JOBS",
        "BAUKIT_QA_DEVICE_OWNER_PID",
        "BAUKIT_GATE_EMULATOR_SESSION",
        "BAUKIT_GATE_SLOT_WAIT_SECONDS",
        "BAUKIT_GATE_RUN_ID",
        "BAUKIT_GATE_STEP",
        "BAUKIT_GATE_HOSTS",
        "BAUKIT_GATE_REMOTE",
        "BAUKIT_GATE_REMOTE_ASK_SECONDS",
        "BAUKIT_GATE_REMOTE_SILENCE_SECONDS",
        "BAUKIT_CLI_TARGET_DIR",
    }
)
EMULATOR_VARIABLES = frozenset(
    {
        "BAUKIT_QA_ANDROID_ACCEL",
        "BAUKIT_QA_ANDROID_CORES",
        "BAUKIT_QA_ANDROID_EMULATORS",
        "BAUKIT_QA_ANDROID_ENGINE",
        "BAUKIT_QA_ANDROID_GPU",
        "BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS",
        "BAUKIT_QA_ANDROID_LOAD_WAIT_SECONDS",
        "BAUKIT_QA_ANDROID_MAX_LOAD_PER_CORE",
        "BAUKIT_QA_ANDROID_MEMORY_MB",
        "BAUKIT_QA_ANDROID_POOL_BASE_PORT",
        "BAUKIT_QA_ANDROID_POOL_DIR",
        "BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS",
        "BAUKIT_QA_ANDROID_POOL_LEASE_TTL_SECONDS",
        "BAUKIT_QA_ANDROID_POOL_POLL_SECONDS",
        "BAUKIT_QA_ANDROID_POOL_SIZE",
        "BAUKIT_QA_ANDROID_POOL_WAIT_SECONDS",
        "BAUKIT_QA_ANDROID_PORT",
        "BAUKIT_QA_ANDROID_WARM_POOL",
        "BAUKIT_QA_ANDROID_WIFI",
        "BAUKIT_QA_APKSIM_CGROUP_PARENT",
        "BAUKIT_QA_DEVICE_BROKER",
        "BAUKIT_QA_DEVICE_BROKER_ARGS",
        "BAUKIT_QA_DEVICE_HEARTBEAT_SECONDS",
        "BAUKIT_QA_DEVICE_LEASE_TTL",
        "BAUKIT_QA_DEVICE_LEASE_WAIT",
        "BAUKIT_QA_DEVICE_PORT_FORWARD",
        "BAUKIT_QA_DEVICE_PORT_FORWARD_START_SECONDS",
        "BAUKIT_QA_HEADLESS",
        "BAUKIT_QA_RENDERER_THREADS",
    }
)
REPOSITORY_URL = re.compile(
    r"(?:[a-z+]+://(?:[^@/]*@)?(?P<host>[^/:]+)(?::\d+)?/|(?:[^@/:]*@)?(?P<scp>[^/:]+):)(?P<path>.+)"
)
UNSAFE_NAME = re.compile(r"[^A-Za-z0-9_.-]")

Git = Callable[..., "str | None"]
Clock = Callable[[], float]


@dataclass(frozen=True)
class Entry:
    step: str
    key: str
    commit: str
    finished: float
    seconds: int
    log: str
    counts: StepCounts | None = None
    host: str = ""

    def describe(self, now: float) -> str:
        counts = f"; {self.counts.describe()}" if self.counts else ""
        host = f" on {self.host}" if self.host else ""
        age = age_text(now - self.finished)
        return f"passed at {self.commit[:SHORT_SHA]}{host}, {age}{counts}"


@dataclass(frozen=True)
class StepSpec:
    name: str
    mode: str
    tokens: frozenset[str]


@dataclass(frozen=True)
class InputMap:
    """gate.py's `--affected` decision for one path: its base tokens, or None for a full gate, and
    whether the tokens name every step that reads the path."""

    tokens_of: Callable[[str], frozenset[str] | None]
    names_every_reader: Callable[[str], bool] = lambda path: False


@dataclass(frozen=True)
class Machinery:
    settings: Path
    files: tuple[Path, ...]


@dataclass(frozen=True)
class StepReads:
    """The tracked files and the scope variables a step reads, as the step itself works them out."""

    files: frozenset[str]
    scope: frozenset[str] = SCOPE_VARIABLES


KeyFor = Callable[[str, Mapping[str, str], str], str]
FindReads = Callable[[Iterable[str], Iterable[str]], tuple[Mapping[str, StepReads], list[str]]]


def no_reads(
    steps: Iterable[str], tracked: Iterable[str]
) -> tuple[Mapping[str, StepReads], list[str]]:
    return {}, []


@dataclass
class ResultCache:
    directory: Path
    keys: dict[str, str]
    head: str
    git: Git
    clock: Clock = time.time
    notes: list[str] = field(default_factory=list)
    stored: list[str] = field(default_factory=list)
    key_for: KeyFor | None = None
    host_keys: dict[str, dict[str, str]] = field(default_factory=dict)

    def add_host(
        self, host: str, steps: Iterable[str], versions: Mapping[str, str], wrapper: str
    ) -> None:
        """Adds the keys of steps that may run on another host with these tool versions."""
        if self.key_for is not None:
            keyed = [name for name in steps if name in self.keys]
            self.host_keys[host] = {name: self.key_for(name, versions, wrapper) for name in keyed}

    def entry_path(self, name: str, key: str) -> Path:
        return self.directory / f"{UNSAFE_NAME.sub('_', name)}-{key}.json"

    def lookup(self, name: str) -> Entry | None:
        if name not in self.keys:
            return None
        on_hosts = [keys[name] for keys in self.host_keys.values() if name in keys]
        for key in dict.fromkeys([self.keys[name], *on_hosts]):
            entry = read_entry(self.entry_path(name, key))
            if entry is not None and entry.key == key and entry.step == name:
                return entry
        return None

    def run_key(self, name: str, hosts: Iterable[str]) -> str | None:
        """The key of a pass on these hosts, or here without one. None when they differ."""
        keys = {self.host_keys.get(host, {}).get(name) for host in hosts} or {self.keys[name]}
        return keys.pop() if len(keys) == 1 else None

    def store(
        self,
        name: str,
        seconds: int,
        log: Path,
        counts: StepCounts | None = None,
        hosts: tuple[str, ...] = (),
    ) -> bool:
        if name not in self.keys:
            return False
        key = self.run_key(name, hosts)
        if key is None:
            self.notes.append(f"cache: {name} not stored, its hosts have different tool versions")
            return False
        if tree_changed(self.git, self.head):
            self.notes.append(f"cache: {name} not stored, the tree changed during the run")
            return False
        where = ", ".join(hosts)
        entry = Entry(name, key, self.head, self.clock(), seconds, str(log), counts, where)
        write_entry(self.entry_path(name, key), entry)
        self.stored.append(name)
        return True


def run_git(*arguments: str) -> str | None:
    result = run_process(["git", *arguments], capture_output=True, text=True, check=False)
    return result.stdout.strip() if result.returncode == 0 else None


def age_text(seconds: float) -> str:
    seconds = max(0, round(seconds))
    if seconds < SECONDS_PER_MINUTE:
        return f"{seconds} s ago"
    if seconds < SECONDS_PER_HOUR:
        return f"{seconds // SECONDS_PER_MINUTE} min ago"
    if seconds < SECONDS_PER_DAY:
        return f"{seconds // SECONDS_PER_HOUR} h ago"
    return f"{seconds // SECONDS_PER_DAY} d ago"


def read_entry(path: Path) -> Entry | None:
    try:
        data = json.loads(path.read_text())
        return Entry(
            str(data["step"]),
            str(data["key"]),
            str(data["commit"]),
            float(data["finished"]),
            int(data["seconds"]),
            str(data["log"]),
            StepCounts(**data["counts"]) if data["counts"] else None,
            str(data.get("host", "")),
        )
    except (OSError, ValueError, KeyError, TypeError):
        return None


def write_entry(path: Path, entry: Entry) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(
        "w", dir=path.parent, prefix=f".{path.name}.", suffix=".tmp", delete=False
    ) as scratch:
        json.dump(asdict(entry), scratch)
    os.replace(scratch.name, path)


def cache_settings(settings: dict) -> dict:
    return settings.get("quality", {}).get("cache", {})


def never_steps(settings: dict) -> frozenset[str]:
    return frozenset(cache_settings(settings).get("never", []))


def scoped_steps(settings: dict) -> frozenset[str]:
    return DEFAULT_SCOPED | frozenset(cache_settings(settings).get("scoped", []))


def probe_commands(settings: dict) -> dict[str, str]:
    return dict(cache_settings(settings).get("probes", DEFAULT_PROBES))


def step_probe_names(settings: dict) -> dict[str, list[str]]:
    return dict(cache_settings(settings).get("step_probes", {}))


def opt_in_probes(settings: dict) -> frozenset[str]:
    return frozenset(cache_settings(settings).get("opt_in_probes", []))


def default_probe_names(names: Iterable[str], settings: dict) -> list[str]:
    opt_in = opt_in_probes(settings)
    return sorted(name for name in names if name not in opt_in)


def settings_error(settings: dict, step_names: Iterable[str]) -> str | None:
    names = set(step_names)
    cache = cache_settings(settings)
    for key in ("never", "scoped"):
        unknown = sorted(set(cache.get(key, [])) - names)
        if unknown:
            return f"gate: quality.cache.{key} names unknown steps: {', '.join(unknown)}"
    probes = probe_commands(settings)
    if not all(isinstance(command, str) and command for command in probes.values()):
        return "gate: quality.cache.probes maps each probe name to a shell command"
    step_probes = step_probe_names(settings)
    unknown = sorted(set(step_probes) - names)
    if unknown:
        return f"gate: quality.cache.step_probes names unknown steps: {', '.join(unknown)}"
    missing = sorted({probe for listed in step_probes.values() for probe in listed} - set(probes))
    if missing:
        return f"gate: quality.cache.step_probes names unknown probes: {', '.join(missing)}"
    unknown_opt_in = sorted(opt_in_probes(settings) - set(probes))
    if unknown_opt_in:
        return (
            f"gate: quality.cache.opt_in_probes names unknown probes: {', '.join(unknown_opt_in)}"
        )
    return None


def disabled_reason(environment: Mapping[str, str], no_cache: bool) -> str | None:
    if no_cache:
        return "--no-cache"
    if environment.get("CI"):
        return "CI is set"
    if environment.get(CACHE_SWITCH, "").lower() == "off":
        return f"{CACHE_SWITCH}=off"
    return None


def path_dependency_reason(settings: dict) -> str | None:
    baukit = settings.get("dependencies", {}).get("baukit", {})
    if isinstance(baukit, dict) and baukit.get("source") == "path":
        return "dependencies.baukit is a path source outside this repository"
    return None


def dirty_reason(git: Git) -> str | None:
    status = git("status", "--porcelain", "--untracked-files=all")
    if status is None:
        return "git status failed"
    return "the tree has uncommitted or untracked files" if status.strip() else None


def tree_changed(git: Git, head: str) -> bool:
    return dirty_reason(git) is not None or git("rev-parse", "HEAD") != head


def tracked_blobs(git: Git) -> dict[str, str]:
    listing = git("ls-files", "-s", "-z", "--full-name", "--", ":/") or ""
    blobs = {}
    for record in listing.split("\0"):
        meta, _, path = record.partition("\t")
        fields = meta.split()
        if path and len(fields) > 1:
            blobs[path] = fields[1]
    return blobs


def classify(paths: Iterable[str], inputs: InputMap) -> dict[str, frozenset[str] | None]:
    """Map each path to the base tokens `--affected` gives it, or None for a full gate."""
    return {path: inputs.tokens_of(path) for path in paths}


def started_products(settings: dict) -> dict[str, frozenset[str]]:
    """Map each step that starts the product to the tokens whose files it does not start."""
    started = {"android-e2e": WEB_TOKENS | DEPLOY_TOKENS, "full-stack-e2e": frozenset()}
    if settings.get("quality", {}).get("webkit_config"):
        started["webkit-repeats"] = MOBILE_TOKENS
    return started


def step_inputs(
    step: StepSpec,
    classes: Mapping[str, frozenset[str] | None],
    started: Mapping[str, frozenset[str]] | None = None,
    every_reader_named: frozenset[str] = frozenset(),
    reads: StepReads | None = None,
) -> list[str]:
    """`every_reader_named` holds the paths whose tokens name every step that reads them."""
    if reads is not None:
        return sorted(
            path
            for path, tokens in classes.items()
            if tokens is None or tokens & step.tokens or path in reads.files
        )
    if step.mode in EVERY_CHANGE_MODES:
        return sorted(classes)
    unread = (started or {}).get(step.name)
    return sorted(
        path
        for path, tokens in classes.items()
        if tokens is None
        or tokens & step.tokens
        or (unread is not None and path not in every_reader_named and tokens - unread)
    )


def newest_release(git: Git) -> str:
    """The tag `contract-breaking.py` compares with, and its commit."""
    tags = git("tag", "--list", "v[0-9]*", "--merged", "HEAD", "--sort=-v:refname") or ""
    tag = next(iter(tags.split()), "")
    return f"{tag} {git('rev-list', '-n', '1', tag)}" if tag else ABSENT


def sha256(parts: Iterable[str]) -> str:
    digest = hashlib.sha256()
    for part in parts:
        digest.update(part.encode())
        digest.update(b"\0")
    return digest.hexdigest()


def machinery_digest(machinery: Machinery) -> str:
    digest = hashlib.sha256()
    for path in sorted({machinery.settings, *machinery.files}):
        digest.update(path.name.encode() + b"\0")
        try:
            digest.update(path.read_bytes())
        except OSError:
            digest.update(b"missing")
        digest.update(b"\0")
    return digest.hexdigest()


def step_environment(environment: Mapping[str, str], *, emulators: bool) -> dict[str, str]:
    """What a step sees. The gate withholds the emulator settings from a step without emulators,
    so they can change neither its result nor its key nor the host it runs on."""
    if emulators:
        return dict(environment)
    return {name: value for name, value in environment.items() if name not in EMULATOR_VARIABLES}


def context_variables(environment: Mapping[str, str]) -> list[str]:
    return [
        name
        for name in sorted(environment)
        if name.startswith(CONTEXT_PREFIX)
        and name not in CONTEXT_EXCLUDED
        and name not in SCOPE_VARIABLES
    ]


def run_context(environment: Mapping[str, str]) -> list[str]:
    return [f"{name}={environment[name]}" for name in context_variables(environment)]


def resolved_base(value: str, git: Git) -> str:
    """The commit a scoped step compares with; without a base the scripts use origin/main."""
    if value:
        return git("merge-base", value, "HEAD") or git("rev-parse", value) or value
    return (
        git("merge-base", "HEAD", "origin/main")
        or git("rev-parse", "--verify", "--quiet", "HEAD^")
        or git("rev-list", "--max-parents=0", "HEAD")
        or ""
    )


def run_scope(
    environment: Mapping[str, str], git: Git, names: frozenset[str] = SCOPE_VARIABLES
) -> list[str]:
    scope = []
    for name in sorted(names):
        value = environment.get(name, "")
        if name == BASE_VARIABLE:
            value = resolved_base(value, git)
        scope.append(f"{name}={value}")
    return scope


SCOPE_READERS = re.compile(
    r"gate_mode|has_token|use_base_revision|BAUKIT_BASE_REVISION|"
    + "|".join(sorted(SCOPE_VARIABLES))
)
STEP_FUNCTION = re.compile(r"^step_(\w+)\(\) \{(.*)$")


def step_bodies(script: str) -> dict[str, str]:
    bodies: dict[str, str] = {}
    current = None
    for line in script.splitlines():
        start = STEP_FUNCTION.match(line)
        if start:
            name, rest = start.group(1).replace("_", "-"), start.group(2)
            bodies[name] = rest
            current = None if rest.rstrip().endswith("}") else name
        elif current is not None and line.startswith("}"):
            current = None
        elif current is not None:
            bodies[current] += "\n" + line
    return bodies


def scope_reading_steps(script: str) -> set[str]:
    """Steps whose shell function reads the run scope, so their key needs `scoped`."""
    return {name for name, body in step_bodies(script).items() if SCOPE_READERS.search(body)}


Prober = Callable[[str], str]


def run_probe(command: str) -> str:
    try:
        result = run_process(
            ["sh", "-c", command],
            capture_output=True,
            text=True,
            timeout=PROBE_TIMEOUT_SECONDS,
            stdin=subprocess.DEVNULL,
        )
    except subprocess.TimeoutExpired:
        return "timeout"
    except OSError:
        return ABSENT
    output = result.stdout.strip()
    if result.returncode != 0 and not output:
        return ABSENT
    return f"{result.returncode}:{output}"


def probe_versions(commands: Mapping[str, str], prober: Prober = run_probe) -> dict[str, str]:
    """Run each probe once, in parallel, and map its name to its output."""
    names = sorted(commands)
    with ThreadPoolExecutor(max_workers=PROBE_WORKERS) as pool:
        outputs = list(pool.map(lambda name: prober(commands[name]), names))
    return dict(zip(names, outputs, strict=True))


def step_tools(
    step: StepSpec, versions: Mapping[str, str], settings: dict, wrapper: str
) -> list[str]:
    names = step_probe_names(settings).get(step.name, default_probe_names(versions, settings))
    tools = [f"tool {name}={versions.get(name, ABSENT)}" for name in sorted(names)]
    return tools if RUST_PROBES.isdisjoint(names) else [*tools, f"rustc wrapper={wrapper}"]


def with_local_output(
    names: Iterable[str], tools: Mapping[str, str], local: Mapping[str, str]
) -> dict[str, str]:
    """Another host's probe outputs together with the ones of this checkout. A host runs its probes
    without the repository, so it can't read a tag or a tree."""
    return {
        name: f"{tools.get(name, ABSENT)}, in the checkout {local.get(name, ABSENT)}"
        for name in names
    }


def step_key(step: StepSpec, shared_parts: list[str], inputs: list[str], blobs: dict) -> str:
    pairs = (f"{path}\t{blobs[path]}" for path in inputs)
    return sha256([FORMAT_VERSION, step.name, *shared_parts, *pairs])


def repository_name(url: str) -> str:
    """`host/owner/repo`, whether the URL uses SSH or HTTPS."""
    found = REPOSITORY_URL.fullmatch(url)
    if found is None:
        return url
    host = (found["host"] or found["scp"]).lower()
    return f"{host}/{found['path'].strip('/').removesuffix('.git')}"


def repo_id(git: Git) -> str:
    origin = git("config", "--get", "remote.origin.url")
    common = git("rev-parse", "--path-format=absolute", "--git-common-dir")
    source = repository_name(origin) if origin else common or ""
    return hashlib.sha256(source.encode()).hexdigest()[:REPO_ID_LENGTH]


def cache_root(environment: Mapping[str, str]) -> Path:
    base = environment.get("XDG_CACHE_HOME") or str(Path.home() / ".cache")
    return Path(base) / "baukit" / "gate-results"


def shared_history_file(environment: Mapping[str, str], git: Git) -> Path | None:
    """Step history shared by every worktree of the repo, beside its result cache. Off
    where the cache is off for the run's settings; `--no-cache` runs still share it."""
    if disabled_reason(environment, no_cache=False) is not None:
        return None
    return cache_root(environment) / repo_id(git) / "step-seconds.txt"


@dataclass(frozen=True)
class CacheRequest:
    steps: list[StepSpec]
    settings: dict
    inputs: InputMap
    machinery: Machinery
    environment: Mapping[str, str]
    no_cache: bool = False
    prober: Prober = run_probe
    emulator_steps: frozenset[str] = frozenset()
    find_reads: FindReads = no_reads


def off_reason(request: CacheRequest, git: Git) -> str | None:
    return (
        disabled_reason(request.environment, request.no_cache)
        or path_dependency_reason(request.settings)
        or dirty_reason(git)
    )


def used_probes(steps: Iterable[StepSpec], settings: dict) -> dict[str, str]:
    commands = probe_commands(settings)
    per_step = step_probe_names(settings)
    default = default_probe_names(commands, settings)
    names = {name for step in steps for name in per_step.get(step.name, default)}
    return {name: commands[name] for name in names if name in commands}


def open_cache(
    request: CacheRequest, git: Git, clock: Clock = time.time
) -> tuple[ResultCache | None, str]:
    reason = off_reason(request, git)
    head = git("rev-parse", "HEAD")
    if reason is None and head is None:
        reason = "HEAD does not resolve"
    if reason is not None or head is None:
        return None, f"cache: off ({reason}); every step runs"
    blobs = tracked_blobs(git)
    classes = classify(blobs, request.inputs)
    machinery = machinery_digest(request.machinery)
    never = never_steps(request.settings)
    keyed = [step for step in request.steps if step.name not in never]
    versions = probe_versions(used_probes(keyed, request.settings), request.prober)
    wrapper = wrapper_identity(request.environment)
    scoped = scoped_steps(request.settings)
    scope = run_scope(request.environment, git) if any(s.name in scoped for s in keyed) else []
    specs = {step.name: step for step in keyed}
    started = started_products(request.settings)
    named = frozenset(path for path in blobs if request.inputs.names_every_reader(path))
    reads, notes = request.find_reads(specs, blobs)
    own_scopes = {
        name: run_scope(request.environment, git, found.scope) for name, found in reads.items()
    }
    release = f"release={newest_release(git)}" if RELEASE_STEPS & specs.keys() else ""

    opt_in = opt_in_probes(request.settings)

    def key_for(name: str, tools: Mapping[str, str], rustc_wrapper: str) -> str:
        step = specs[name]
        if tools is not versions:
            tools = {**tools, **with_local_output(opt_in, tools, versions)}
        parts = [
            machinery,
            *run_context(
                step_environment(request.environment, emulators=name in request.emulator_steps)
            ),
            *(own_scopes.get(name, scope) if name in scoped else []),
            *([release] if name in RELEASE_STEPS else []),
            *step_tools(step, tools, request.settings, rustc_wrapper),
        ]
        inputs = step_inputs(step, classes, started, named, reads.get(name))
        return step_key(step, parts, inputs, blobs)

    keys = {name: key_for(name, versions, wrapper) for name in specs}
    directory = cache_root(request.environment) / repo_id(git)
    cache = ResultCache(directory, keys, head, git, clock, notes, key_for=key_for)
    never_text = f"; never cached: {', '.join(sorted(never))}" if never else ""
    return cache, f"cache: on in {directory}{never_text}"


def is_covered(cached: Mapping[str, Entry], entry: Entry) -> bool:
    """Whether the step that did this pass's work, if any, is a cached pass that did it."""
    if entry.counts is None or entry.counts.covered_by is None:
        return True
    provider = cached.get(entry.counts.covered_by)
    return provider is not None and provider.counts is not None and provider.counts.covered > 0


def cached_steps(
    cache: ResultCache | None, after: Mapping[str, tuple[str, ...]]
) -> dict[str, Entry]:
    """Return the cached passes, minus any step a step that really runs depends on.

    A cached step produces nothing, so a step that runs after it must find what the
    provider would have built (installed packages, a build) and the provider runs too.
    A pass that another step covered goes too, unless that step's pass stays.
    """
    if cache is None:
        return {}
    cached = {name: entry for name in after if (entry := cache.lookup(name)) is not None}
    changed = True
    while changed:
        uncovered = [name for name, entry in cached.items() if not is_covered(cached, entry)]
        for name in uncovered:
            del cached[name]
        changed = bool(uncovered)
        for name, dependencies in after.items():
            if name in cached:
                continue
            for dependency in dependencies:
                if dependency in cached:
                    del cached[dependency]
                    changed = True
    return cached


@dataclass(frozen=True)
class CachedRun:
    cache: ResultCache | None = None
    passes: dict[str, Entry] = field(default_factory=dict)
    status: str = ""


def cache_stats(planned: Iterable[str], cached: CachedRun) -> dict:
    names = list(planned)
    cache = cached.cache
    return {
        "status": cached.status,
        "planned": len(names),
        "cached": sorted(name for name in names if name in cached.passes),
        "keyed": len(cache.keys) if cache else 0,
        "stored": sorted(cache.stored) if cache else [],
    }


def write_cache_stats(path: Path, stats: dict) -> None:
    path.write_text(json.dumps(stats, indent=2) + "\n")
