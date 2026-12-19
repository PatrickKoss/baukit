"""Choose the compiler cache and the test threads of a gate run.

When `sccache` is installed on `PATH`, the gate runs cargo steps through it with
`CARGO_INCREMENTAL=0` and `SCCACHE_BASEDIRS` defaulting to the checkout root so
sibling worktrees strip their own root prefix and share cache hits. Unlike kache, sccache writes
writable build outputs and can share a target directory with unwrapped builds.

`[gate] compiler-cache = true` in the settings falls back to kache when sccache is absent, also
with `CARGO_INCREMENTAL=0`, because kache cannot store incremental output. A `RUSTC_WRAPPER` in the
environment, also an empty one, wins over both auto-detection and the setting, and
`--no-compiler-cache` wins over everything.

`[gate] nextest-threads` sets how many tests nextest runs at once. Tests mostly wait for
containers, so the count does not follow the cores a step gets, only the memory of the host.
"""

from __future__ import annotations

import shutil
from collections.abc import Callable, Mapping
from pathlib import Path

from process_runner import run_process

WRAPPER_VARIABLE = "RUSTC_WRAPPER"
PREFERRED_CACHE = "sccache"
FALLBACK_CACHE = "kache"
SCCACHE_BASEDIRS_VARIABLE = "SCCACHE_BASEDIRS"
COMPILER_CACHE_KEY = "compiler-cache"
NEXTEST_THREADS_KEY = "nextest-threads"
DEFAULT_NEXTEST_THREADS = 8
WRAPPER_CACHE_DIRS = {"sccache": ("SCCACHE_DIR", "sccache"), "kache": ("KACHE_CACHE_DIR", "kache")}

Which = Callable[[str], str | None]


def gate_table(settings: Mapping) -> Mapping:
    table = settings.get("gate", {})
    return table if isinstance(table, dict) else {}


def compiler_settings_error(settings: Mapping) -> str | None:
    table = gate_table(settings)
    cache = table.get(COMPILER_CACHE_KEY, False)
    if not isinstance(cache, bool):
        return f"gate: gate.{COMPILER_CACHE_KEY} must be true or false, got {cache!r}"
    threads = table.get(NEXTEST_THREADS_KEY, DEFAULT_NEXTEST_THREADS)
    if isinstance(threads, bool) or not isinstance(threads, int) or threads < 1:
        return f"gate: gate.{NEXTEST_THREADS_KEY} must be a positive integer, got {threads!r}"
    return None


def _configure_wrapper_env(
    wrapper: str, environment: dict[str, str], disable_incremental: bool, basedir: Path | None
) -> None:
    name = Path(wrapper).name
    if disable_incremental or name == PREFERRED_CACHE:
        environment["CARGO_INCREMENTAL"] = "0"
    if name == PREFERRED_CACHE:
        root = basedir if basedir is not None else Path.cwd().resolve()
        environment.setdefault(SCCACHE_BASEDIRS_VARIABLE, str(root))


def choose_wrapper(
    environment: dict[str, str],
    settings: Mapping,
    disabled: bool,
    which: Which = shutil.which,
    basedir: Path | None = None,
) -> str:
    """Set the wrapper variables of the run and return the line the gate prints."""
    if disabled:
        environment[WRAPPER_VARIABLE] = ""
        return "rustc wrapper none (--no-compiler-cache)"
    wanted = gate_table(settings).get(COMPILER_CACHE_KEY, False)
    if WRAPPER_VARIABLE in environment:
        wrapper = environment[WRAPPER_VARIABLE]
        if not wrapper:
            return (
                f"rustc wrapper none (gate.{COMPILER_CACHE_KEY} or {WRAPPER_VARIABLE} turns one on)"
            )
        _configure_wrapper_env(wrapper, environment, wanted, basedir)
        return describe_wrapper(wrapper, environment)

    wrapper = which(PREFERRED_CACHE) or ""
    if not wrapper and wanted:
        wrapper = which(FALLBACK_CACHE) or ""
        if not wrapper:
            environment[WRAPPER_VARIABLE] = ""
            return (
                f"rustc wrapper none (gate.{COMPILER_CACHE_KEY} is on, "
                f"neither {PREFERRED_CACHE} nor {FALLBACK_CACHE} is installed)"
            )
    environment[WRAPPER_VARIABLE] = wrapper
    if not wrapper:
        return (
            f"rustc wrapper none (install {PREFERRED_CACHE}, "
            f"set gate.{COMPILER_CACHE_KEY}, or set {WRAPPER_VARIABLE})"
        )
    _configure_wrapper_env(wrapper, environment, wanted, basedir)
    return describe_wrapper(wrapper, environment)


def describe_wrapper(wrapper: str, environment: Mapping[str, str]) -> str:
    known = WRAPPER_CACHE_DIRS.get(Path(wrapper).name)
    if known is None:
        return f"rustc wrapper {wrapper}"
    variable, folder = known
    cache_home = Path(environment.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    cache_dir = environment.get(variable) or str(cache_home / folder)
    return f"rustc wrapper {wrapper}, cache dir {cache_dir}"


def wrapper_identity(environment: Mapping[str, str]) -> str:
    """The wrapper's name and version for the result keys; its path differs between hosts."""
    wrapper = environment.get(WRAPPER_VARIABLE, "")
    if not wrapper:
        return "none"
    result = run_process([wrapper, "--version"], capture_output=True, text=True, check=False)
    return f"{Path(wrapper).name} {result.stdout.strip()}"


def nextest_threads(settings: Mapping, memory_mb: int | None, worker_memory_mb: int) -> int:
    threads = gate_table(settings).get(NEXTEST_THREADS_KEY, DEFAULT_NEXTEST_THREADS)
    if memory_mb is None or worker_memory_mb <= 0:
        return threads
    return max(1, min(threads, memory_mb // worker_memory_mb))
