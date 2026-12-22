#!/usr/bin/env python3
"""Labels the Compose projects of scripts/trace-e2e.sh and removes the ones whose product is gone.

A run that is killed leaves its containers behind. The next run of the same product removes them,
but no run comes when the worktree with the product was deleted. So every container, network,
volume and image carries the product's directory in LABEL. `sweep` removes the objects whose
directory no longer exists. It asks Docker for the label only and never looks at a name.

  trace_e2e_projects.py label PRODUCT <config.json >override.json
  trace_e2e_projects.py sweep
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

from process_runner import run_process

LABEL = "dev.baukit.trace-e2e.product"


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


def label_override(config: dict, product: str) -> dict:
    # Compose reads `$` as the start of a variable.
    labels = {LABEL: product.replace("$", "$$")}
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


def labelled(kind: Kind) -> Iterator[tuple[str, str]]:
    listed = docker(*kind.list, "--quiet", "--filter", f"label={LABEL}")
    if listed.returncode != 0:
        report(f"could not list the {kind.name}s of trace runs: {listed.stderr.strip()}")
        return
    template = f'{{{{index {kind.labels} "{LABEL}"}}}}'
    for identifier in dict.fromkeys(listed.stdout.split()):
        # Another run may have removed it since.
        shown = docker(kind.name, "inspect", "--format", template, identifier)
        if shown.returncode == 0:
            yield identifier, shown.stdout.strip()


def is_gone(product: str) -> bool:
    """Only a missing directory counts. One this user may not read can still be in use."""
    if not product.startswith("/"):
        return False
    try:
        os.stat(product)
    except (FileNotFoundError, NotADirectoryError):
        return True
    except OSError:
        return False
    return False


def sweep() -> None:
    for kind in KINDS:
        for identifier, product in labelled(kind):
            if not is_gone(product):
                continue
            removed = docker(*kind.remove, identifier)
            outcome = "removed" if removed.returncode == 0 else "could not remove"
            report(f"{outcome} {kind.name} {identifier} of the deleted product {product}")


def report(line: str) -> None:
    print(line, file=sys.stderr)


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("label").add_argument("product", type=Path)
    commands.add_parser("sweep")
    args = parser.parse_args(argv)
    if args.command == "sweep":
        sweep()
        return
    json.dump(label_override(json.load(sys.stdin), str(args.product.resolve())), sys.stdout)


if __name__ == "__main__":
    main()
