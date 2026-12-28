"""The build that every checkout of a product on this host shares for its mutation runs.

A first build of the tests takes minutes, and a gate often runs in a worktree that is new. So the
copy of the repository, the Cargo target directory and the times the next run needs lie in
$XDG_CACHE_HOME/baukit/mutants/PRODUCT, by default under ~/.cache. The verdicts stay in the
checkout's .mutants.

The folders of all products together take at most LIMIT_GB, or BAUKIT_MUTANTS_CACHE_GB. A run that
needs more empties the folders of the products that ran longest ago. It takes the lock of a folder
first and leaves one alone that another run holds. Only the lock file stays.
"""

from __future__ import annotations

import contextlib
import os
import re
import shutil
import stat
from collections.abc import Iterator, Mapping
from dataclasses import dataclass
from pathlib import Path

from mutants_progress import RUN_LOCK, InUse, only_run, read_json, write_json

LIMIT_VARIABLE = "BAUKIT_MUTANTS_CACHE_GB"
LIMIT_GB = 20
BYTES_PER_GB = 1024**3
# What the build of a large product with all its tests and some mutants takes, rounded up.
COLD_BUILD_BYTES = 13 * BYTES_PER_GB
# The same with a compiler cache, which turns incremental compilation off.
COLD_CACHED_BUILD_BYTES = 7 * BYTES_PER_GB
# What a run adds to a build that is there: the changed crates once more, and the test logs.
LATER_BUILD_BYTES = 2 * BYTES_PER_GB
BLOCK_BYTES = 512
PRODUCT_NAME = re.compile(r"[a-z][a-z0-9-]*")
COMPILER = "rustc.txt"
WRAPPER_VARIABLE = "RUSTC_WRAPPER"
PREFERRED_CACHE = "sccache"
FALLBACK_CACHE = "kache"
CAPPED_LINTS = "--cap-lints=warn"
FLAG_SEPARATOR = "\x1f"
EMPTY_RUNS = "empty-runs.json"
TARGET = "target"
# Cargo writes one such file for each part of a crate it has built.
FINISHED_UNITS = ("*/.fingerprint/*/*.json", "*/*/.fingerprint/*/*.json")
NODE_MODULES = "node_modules"


class DiskShort(Exception):
    """The disk has less free space than the build needs."""


@dataclass(frozen=True)
class Build:
    """The folder with the mutated copy of the repository, and the Cargo target directory."""

    folder: Path
    target: Path

    @property
    def tree(self) -> Path:
        return self.folder / "tree"

    @property
    def empty_runs(self) -> int:
        """How many runs in a row got no result."""
        return read_json(self.folder / EMPTY_RUNS).get("runs", 0)

    @property
    def unconfirmed_runs(self) -> int:
        """How many runs since the last tested mutant had no time to confirm a caught one."""
        return read_json(self.folder / EMPTY_RUNS).get("unconfirmed", 0)

    def count_empty_run(self) -> int:
        return self.count("runs")

    def count_unconfirmed_run(self) -> int:
        """Counts a run that caught mutants and had no time to confirm one of them."""
        return self.count("unconfirmed")

    def count(self, kind: str) -> int:
        counts = read_json(self.folder / EMPTY_RUNS)
        counts[kind] = counts.get(kind, 0) + 1
        self.folder.mkdir(parents=True, exist_ok=True)
        write_json(self.folder / EMPTY_RUNS, counts)
        return counts[kind]

    def forget_empty_runs(self) -> None:
        (self.folder / EMPTY_RUNS).unlink(missing_ok=True)

    def drop_other_compiler(self, compiler: str) -> None:
        """Empty the kept build once the compiler or its wrapper changed.

        Old builds would pile up, and kache leaves read-only files that no other build can replace.
        """
        stored = self.folder / COMPILER
        if self.target != self.folder / TARGET:
            return
        if not stored.is_file() or stored.read_text() != compiler:
            delete(self.target)
            self.folder.mkdir(parents=True, exist_ok=True)
            stored.write_text(compiler)


def compiler_environment(settings: Mapping) -> dict[str, str]:
    """The compiler cache the gate would choose, so a build by hand and the gate share theirs.

    RUSTC_WRAPPER in the environment wins, also an empty one. Without it Cargo would take
    the wrapper that ~/.cargo/config.toml names.
    """
    wrapper = os.environ.get(WRAPPER_VARIABLE)
    if wrapper is None:
        wrapper = shutil.which(PREFERRED_CACHE)
        if wrapper is None and settings.get("gate", {}).get("compiler-cache") is True:
            wrapper = shutil.which(FALLBACK_CACHE)
    chosen = {WRAPPER_VARIABLE: wrapper or ""}
    if Path(wrapper or "").name in (PREFERRED_CACHE, FALLBACK_CACHE):
        chosen["CARGO_INCREMENTAL"] = "0"
    return chosen


def capped_lints(settings: Mapping, environment: Mapping[str, str]) -> dict[str, str]:
    """The compiler flags cargo-mutants gives its own builds under `cap_lints` in its settings.

    Other flags in a run without a mutant would make Cargo build every dependency again.
    """
    if not settings.get("cap_lints"):
        return {}
    encoded = environment.get("CARGO_ENCODED_RUSTFLAGS")
    if encoded is None:
        flags = [flag for flag in environment.get("RUSTFLAGS", "").split(" ") if flag]
    else:
        flags = [encoded] if encoded else []
    return {"CARGO_ENCODED_RUSTFLAGS": FLAG_SEPARATOR.join([*flags, CAPPED_LINTS])}


def compiler_identity(rustc: str, environment: Mapping[str, str]) -> str:
    """The version of rustc and the name of its wrapper, which must stay the same in one build."""
    return f"{rustc.rstrip()}\nwrapper: {Path(environment[WRAPPER_VARIABLE]).name or 'none'}\n"


def finished_units(target: Path, since: float) -> int:
    """How many parts of crates Cargo finished since then, which the next build starts from.

    It misses the work on a crate that did not finish, and counts one that an earlier run had built
    from other sources.
    """
    found = 0
    for pattern in FINISHED_UNITS:
        for path in target.glob(pattern):
            with contextlib.suppress(FileNotFoundError):
                found += path.stat().st_mtime >= since
    return found


def drop_stale_entries(root: Path, tree: Path, wanted: set[str]) -> None:
    """Remove what the copy of another version or checkout left in `tree`."""
    modules = installed_node_modules(root, tree, wanted)
    for path in copied_entries(tree):
        if path.name == NODE_MODULES and path.is_symlink():
            stale = path.readlink() != modules.get(path)
        else:
            stale = path.relative_to(tree).as_posix() not in wanted
        if stale:
            remove_with_empty_folders(path, tree)


def link_node_modules(root: Path, tree: Path, wanted: set[str]) -> None:
    """Link each installed `node_modules` next to a listed package.json, so tests can run node."""
    for link, installed in installed_node_modules(root, tree, wanted).items():
        if not link.is_symlink():
            link.symlink_to(installed, target_is_directory=True)


def installed_node_modules(root: Path, tree: Path, wanted: set[str]) -> dict[Path, Path]:
    parents = [Path(name).parent for name in wanted if Path(name).name == "package.json"]
    return {
        tree / parent / NODE_MODULES: root / parent / NODE_MODULES
        for parent in parents
        if (root / parent / NODE_MODULES).is_dir()
    }


def copied_entries(tree: Path) -> list[Path]:
    """Files and links in `tree`. A linked `node_modules` folder is one entry."""
    entries = []
    for directory, folders, files in os.walk(tree):
        here = Path(directory)
        entries += [here / name for name in files]
        entries += [here / name for name in folders if (here / name).is_symlink()]
    return entries


def remove_with_empty_folders(path: Path, tree: Path) -> None:
    """Cargo refuses the empty folder of a crate that another checkout has."""
    path.unlink()
    with contextlib.suppress(OSError):
        for folder in path.relative_to(tree).parents[:-1]:
            (tree / folder).rmdir()


def product_folder(product: object) -> Path:
    if not isinstance(product, str) or not PRODUCT_NAME.fullmatch(product):
        raise SystemExit(
            f"mutants: [app] name in baukit.toml names the build folder and must be lowercase "
            f"letters, digits and hyphens, not {product!r}"
        )
    folder = every_folder() / product
    if folder.is_symlink():
        raise SystemExit(f"mutants: {folder} is a link; delete it")
    return folder


def every_folder() -> Path:
    cache = os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache"
    return Path(cache, "baukit", "mutants")


def limit_bytes() -> int:
    configured = os.environ.get(LIMIT_VARIABLE, "").strip()
    if not configured:
        return LIMIT_GB * BYTES_PER_GB
    if not configured.isdecimal() or int(configured) < 1:
        raise SystemExit(f"mutants: {LIMIT_VARIABLE} must be a positive integer")
    return int(configured) * BYTES_PER_GB


@contextlib.contextmanager
def shared_build(product: object, compiler: str) -> Iterator[Build]:
    """The build of `product` for this run alone. Raises InUse or DiskShort."""
    folder = product_folder(product)
    with only_run(folder):
        build = Build(folder, folder / TARGET)
        build.drop_other_compiler(compiler)
        make_room(build, cold_build_bytes(compiler))
        yield build


def cold_build_bytes(compiler: str) -> int:
    """What a whole build takes with the compiler that `compiler_identity` describes."""
    wrapper = compiler.rstrip().rpartition("wrapper: ")[2]
    cached = wrapper in (PREFERRED_CACHE, FALLBACK_CACHE)
    return COLD_CACHED_BUILD_BYTES if cached else COLD_BUILD_BYTES


def make_room(build: Build, whole: int) -> None:
    """Keep the folders of all products below the limit, with what this build still adds."""
    limit, own = limit_bytes(), disk_usage(build.folder)
    if own > limit:
        delete(build.target)
        own = disk_usage(build.folder)
    adds = max(whole - own, LATER_BUILD_BYTES)
    others = {folder: disk_usage(folder) for folder in other_products(build.folder)}
    used = own + sum(others.values())
    for folder, size in others.items():
        if used + adds <= limit and free_bytes(build.folder) >= adds:
            break
        if size and emptied(folder):
            print(f"mutants: emptied {folder}, which ran longest ago, {size / BYTES_PER_GB:.1f} GB")
            used -= size
    free = free_bytes(build.folder)
    if free < adds:
        raise DiskShort(
            f"the disk has {free / BYTES_PER_GB:.1f} GB free and the build needs "
            f"{adds / BYTES_PER_GB:.0f} GB"
        )


def other_products(own: Path) -> list[Path]:
    """The folders of the other products, the one that ran longest ago first."""
    found = [
        folder
        for folder in own.parent.iterdir()
        if folder != own and PRODUCT_NAME.fullmatch(folder.name) and is_folder(folder)
    ]
    return sorted(found, key=last_run)


def last_run(folder: Path) -> float:
    lock = folder / RUN_LOCK
    return lock.stat().st_mtime if lock.is_file() else 0.0


def is_folder(path: Path) -> bool:
    return path.is_dir() and not path.is_symlink()


def emptied(folder: Path) -> bool:
    """Delete what the folder holds, or return False while a run uses it.

    The lock file stays. A run that opened it before could otherwise lock a file that is gone.
    """
    try:
        with only_run(folder):
            for entry in folder.iterdir():
                if entry.name != RUN_LOCK:
                    delete(entry)
    except InUse:
        return False
    return True


def delete(path: Path) -> None:
    if is_folder(path):
        make_folders_writable(path)
        shutil.rmtree(path, ignore_errors=True)
    else:
        path.unlink(missing_ok=True)


def make_folders_writable(path: Path) -> None:
    for directory, folders, _ in os.walk(path):
        for name in folders:
            folder = Path(directory, name)
            if not folder.is_symlink() and not os.access(folder, os.W_OK | os.X_OK):
                folder.chmod(folder.stat().st_mode | stat.S_IRWXU)


def free_bytes(path: Path) -> int:
    return shutil.disk_usage(path).free


def disk_usage(folder: Path) -> int:
    """The bytes on disk. Cargo links many of its files twice, and each counts once."""
    seen, used = set(), 0
    for directory, _, files in os.walk(folder):
        for name in files:
            with contextlib.suppress(FileNotFoundError):
                found = os.lstat(Path(directory, name))
                if (found.st_dev, found.st_ino) not in seen:
                    seen.add((found.st_dev, found.st_ino))
                    used += found.st_blocks * BLOCK_BYTES
    return used
