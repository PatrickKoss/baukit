#!/usr/bin/env python3
from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
from pathlib import Path

from process_runner import run_process
from step_count import note


def linked_examples(root: Path) -> list[Path]:
    examples = root / "examples"
    packages = (root / "typescript/packages").resolve()
    directories = set()
    for directory, children, files in os.walk(examples):
        children[:] = sorted(name for name in children if name not in {"node_modules", ".git"})
        if "package.json" not in files:
            continue
        manifest_dir = Path(directory)
        manifest = json.loads((manifest_dir / "package.json").read_text())
        requirements = (
            requirement
            for group in (
                "dependencies",
                "devDependencies",
                "optionalDependencies",
                "peerDependencies",
            )
            for requirement in manifest.get(group, {}).values()
        )
        if not any(
            requirement.startswith(("file:", "link:"))
            and (manifest_dir / requirement.split(":", 1)[1]).resolve().is_relative_to(packages)
            for requirement in requirements
        ):
            continue
        lock_dir = manifest_dir
        while not (lock_dir / "pnpm-lock.yaml").is_file():
            if lock_dir == examples:
                raise ValueError(f"Missing pnpm-lock.yaml for {manifest_dir.relative_to(root)}")
            lock_dir = lock_dir.parent
        directories.add(lock_dir)
    return sorted(directories)


REGISTRY_BAUKIT_PACKAGE = re.compile(r"^  '(@baukit/[^@']+@\d[^'(]*)", re.MULTILINE)


def registry_packages(lockfile: Path) -> list[str]:
    """Our own packages that the lockfile takes from npm instead of from this checkout."""
    return sorted(set(REGISTRY_BAUKIT_PACKAGE.findall(lockfile.read_text())))


NESTED_CARGO_LOCKFILES = (("rust", "*/**/Cargo.lock"), ("examples", "**/Cargo.lock"))
SKIPPED_DIRECTORIES = {"target", "node_modules"}


def nested_cargo_manifests(root: Path) -> list[Path]:
    return sorted(
        lockfile.with_name("Cargo.toml")
        for base, pattern in NESTED_CARGO_LOCKFILES
        for lockfile in (root / base).glob(pattern)
        if SKIPPED_DIRECTORIES.isdisjoint(lockfile.relative_to(root / base).parts)
    )


def stale_cargo_lockfiles(root: Path) -> list[Path]:
    stale = []
    for manifest in nested_cargo_manifests(root):
        result = run_process(
            [
                "cargo",
                "metadata",
                "--locked",
                "--format-version",
                "1",
                "--manifest-path",
                str(manifest),
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )
        if result.returncode:
            print(result.stderr, end="", flush=True)
            stale.append(manifest.with_name("Cargo.lock").relative_to(root))
    return stale


def main() -> None:
    parser = argparse.ArgumentParser(
        description=(
            "Check lockfiles for examples linked to local TypeScript packages"
            " and for the cargo workspaces nested under rust/ and examples/."
        )
    )
    parser.add_argument(
        "--refresh",
        action="store_true",
        help="Refresh lockfiles after changing local packages.",
    )
    arguments = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    examples = linked_examples(root)
    for directory in examples:
        action = "Refreshing" if arguments.refresh else "Checking"
        print(f"{action} {directory.relative_to(root)}/pnpm-lock.yaml", flush=True)
        run_process(
            [
                "corepack",
                "pnpm",
                "install",
                "--lockfile-only",
                "--ignore-scripts",
                "--no-frozen-lockfile" if arguments.refresh else "--frozen-lockfile",
            ],
            cwd=directory,
            check=True,
        )
        if packages := registry_packages(directory / "pnpm-lock.yaml"):
            raise SystemExit(
                f"{directory.relative_to(root)} takes {', '.join(packages)} from npm;"
                " add an override with the local path to its pnpm-workspace.yaml"
            )
    if arguments.refresh:
        return
    stale = stale_cargo_lockfiles(root)
    note(f"checked {len(examples) + len(nested_cargo_manifests(root))} lockfiles")
    if stale:
        names = ", ".join(str(path) for path in stale)
        raise SystemExit(f"Stale Cargo.lock outside the rust workspace: {names}")


if __name__ == "__main__":
    main()
