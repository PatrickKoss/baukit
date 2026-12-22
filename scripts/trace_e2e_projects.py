#!/usr/bin/env python3
"""Labels the Compose projects of scripts/trace-e2e.sh and removes the ones whose product is gone.

A run that is killed leaves its containers behind. The next run of the same product removes them,
but no run comes when the worktree with the product was deleted. So every container, network,
volume and image carries labels: the product's directory, the host and user that made it, the device
of the directory, and a lock file that the run holds. `sweep` removes the objects of this host and
user whose directory is gone from its device and whose lock is free. It keeps everything else, also
an object that lacks a label, and never looks at a name.

  trace_e2e_projects.py lock PRODUCT
  trace_e2e_projects.py label PRODUCT <config.json >override.json
  trace_e2e_projects.py sweep
"""

from __future__ import annotations

import argparse
import contextlib
import fcntl
import hashlib
import json
import os
import subprocess
import sys
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

from process_runner import run_process

LABEL = "dev.baukit.trace-e2e.product"
HOST_LABEL = "dev.baukit.trace-e2e.host"
DEVICE_LABEL = "dev.baukit.trace-e2e.device"
LOCK_LABEL = "dev.baukit.trace-e2e.lock"
MACHINE_ID = Path("/etc/machine-id")
LIST_COMMAND = f"docker ps --all --filter label={LABEL}"


@dataclass(frozen=True)
class Kind:
    name: str
    list: tuple[str, ...]
    labels: str
    remove: tuple[str, ...]


# Containers first: a network, volume or image in use cannot be removed.
KINDS = (
    Kind("container", ("ps", "--all"), ".Config.Labels", ("rm", "--force", "--volumes")),
    Kind("network", ("network", "ls"), ".Labels", ("network", "rm")),
    Kind("volume", ("volume", "ls"), ".Labels", ("volume", "rm")),
    Kind("image", ("image", "ls"), ".Config.Labels", ("image", "rm", "--force")),
)


def digest(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()[:16]


def host() -> str:
    """This user on this machine, hashed. Empty when the machine has no id."""
    try:
        machine = MACHINE_ID.read_text().strip()
    except OSError:
        return ""
    return digest(f"{HOST_LABEL} {machine} {os.getuid()}") if machine else ""


def lock_path(product: Path) -> Path:
    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    return cache / "baukit" / "trace-e2e-projects" / f"{digest(str(product))}.lock"


def product_labels(product: Path) -> dict[str, str]:
    return {
        LABEL: str(product),
        HOST_LABEL: host(),
        DEVICE_LABEL: str(product.stat().st_dev),
        LOCK_LABEL: str(lock_path(product)),
    }


def label_override(config: dict, product_labels: dict[str, str]) -> dict:
    # Compose reads `$` as the start of a variable.
    labels = {name: value.replace("$", "$$") for name, value in product_labels.items()}
    override: dict = {"services": {}}
    for name, service in config["services"].items():
        entry: dict = {"labels": labels}
        if service.get("build"):
            entry["build"] = {"labels": labels}
        override["services"][name] = entry
    for section in ("networks", "volumes"):
        own = {
            name: {"labels": labels}
            for name, settings in (config.get(section) or {}).items()
            if not (settings or {}).get("external")
        }
        if own:
            override[section] = own
    return override


def docker(*arguments: str) -> subprocess.CompletedProcess[str]:
    return run_process(["docker", *arguments], capture_output=True, text=True)


def labelled(kind: Kind) -> Iterator[tuple[str, dict[str, str]]]:
    listed = docker(*kind.list, "--quiet", "--filter", f"label={LABEL}")
    if listed.returncode != 0:
        report(f"could not list the {kind.name}s of trace runs: {listed.stderr.strip()}")
        return
    template = f"{{{{json {kind.labels}}}}}"
    for identifier in dict.fromkeys(listed.stdout.split()):
        # Another run may have removed it since.
        shown = docker(kind.name, "inspect", "--format", template, identifier)
        if shown.returncode == 0:
            yield identifier, json.loads(shown.stdout) or {}


def device_without(product: str) -> str | None:
    """The device of the nearest existing directory above a product that is missing.

    None when the product exists. An error other than a missing file says nothing, so it counts
    as existing.
    """
    path = Path(product)
    if not path.is_absolute():
        return None
    for candidate in (path, *path.parents):
        try:
            found = os.stat(candidate)
        except (FileNotFoundError, NotADirectoryError):
            continue
        except OSError:
            return None
        return None if candidate == path else str(found.st_dev)
    return None


@contextlib.contextmanager
def unused(lock: str) -> Iterator[bool]:
    """Holds the project's lock when no run has it. A lock file that is missing proves nothing."""
    try:
        descriptor = os.open(lock, os.O_RDONLY)
    except OSError:
        yield False
        return
    try:
        yield try_lock(descriptor)
    finally:
        os.close(descriptor)


def try_lock(descriptor: int) -> bool:
    """Takes the exclusive lock unless somebody holds it."""
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        return False
    return True


def sweep() -> None:
    this_host = host()
    if not this_host:
        report("this machine has no id, so no trace run is swept")
        return
    moved: set[str] = set()
    for kind in KINDS:
        for identifier, labels in labelled(kind):
            product = labels.get(LABEL, "")
            if labels.get(HOST_LABEL) != this_host:
                continue
            device = device_without(product)
            if device is None:
                continue
            if device != labels.get(DEVICE_LABEL):
                # A mount that is away brings the product back. A reboot can change the number too.
                moved.add(product)
                continue
            with unused(labels.get(LOCK_LABEL, "")) as free:
                if free:
                    remove(kind, identifier, product)
                else:
                    report(f"kept {kind.name} {identifier}: a run may still use {product}")
    for product in sorted(moved):
        report(
            f"kept what belongs to {product}: it is missing, but its device differs. "
            f"To remove by hand: {LIST_COMMAND}"
        )


def remove(kind: Kind, identifier: str, product: str) -> None:
    removed = docker(*kind.remove, identifier)
    outcome = "removed" if removed.returncode == 0 else "could not remove"
    report(f"{outcome} {kind.name} {identifier} of the deleted product {product}")


def report(line: str) -> None:
    print(line, file=sys.stderr)


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("label").add_argument("product", type=Path)
    commands.add_parser("lock").add_argument("product", type=Path)
    commands.add_parser("sweep")
    args = parser.parse_args(argv)
    if args.command == "sweep":
        sweep()
        return
    product = args.product.resolve()
    if args.command == "lock":
        lock = lock_path(product)
        lock.parent.mkdir(parents=True, exist_ok=True)
        print(lock)
        return
    json.dump(label_override(json.load(sys.stdin), product_labels(product)), sys.stdout)


if __name__ == "__main__":
    main()
