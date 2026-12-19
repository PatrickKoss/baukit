#!/usr/bin/env python3
"""Reject local dependency specifiers and verify packed exports in npm archives."""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import shlex
import shutil
import subprocess
import tarfile
import tempfile
from pathlib import Path
from typing import NamedTuple

from process_runner import run_process
from release_packages import typescript_manifests
from step_count import note

ROOT = Path(__file__).resolve().parents[1]
DEPENDENCY_GROUPS = ("dependencies", "peerDependencies", "optionalDependencies")
LOCAL_PROTOCOLS = ("workspace:", "link:", "file:")
PACKED_EXPORTS_MARKER = "test-packed-exports.mjs"
DEFAULT_MAX_WORKERS = 8


class PackedPackage(NamedTuple):
    directory: Path
    name: str
    dependencies: dict[str, str]
    export_args: tuple[str, ...] | None


def packed_filename(output: str, directory: Path) -> str:
    """npm 11 prints a list of archives; npm 12 prints an object keyed by package name."""
    packed = json.loads(output)
    archives = list(packed.values()) if isinstance(packed, dict) else packed
    if len(archives) != 1:
        raise ValueError(f"{directory}: expected one npm archive")
    return archives[0]["filename"]


def worker_count(total: int, requested: int | None = None) -> int:
    if requested is not None:
        return max(1, min(total, requested))
    env_workers = os.environ.get("BAUKIT_GATE_WORKERS", "").strip()
    if env_workers.isdigit() and int(env_workers) > 0:
        return max(1, min(total, int(env_workers)))
    return max(1, min(total, os.cpu_count() or 4, DEFAULT_MAX_WORKERS))


def packed_exports_args(manifest: dict[str, object]) -> tuple[str, ...] | None:
    scripts = manifest.get("scripts")
    if not isinstance(scripts, dict):
        return None
    test_script = scripts.get("test")
    if not isinstance(test_script, str) or PACKED_EXPORTS_MARKER not in test_script:
        return None
    tail = test_script.split(PACKED_EXPORTS_MARKER, 1)[1]
    for separator in ("&&", "||", ";", "|"):
        tail = tail.split(separator, 1)[0]
    return tuple(shlex.split(tail.strip()))


def validate_manifest_dependencies(package: dict[str, object]) -> None:
    problems = [
        f"{package['name']} {group}: {name} requires {specifier}"
        for group in DEPENDENCY_GROUPS
        for name, specifier in package.get(group, {}).items()
        if isinstance(specifier, str) and specifier.startswith(LOCAL_PROTOCOLS)
    ]
    if problems:
        raise ValueError("\n".join(problems))


def extract_archive(archive: tarfile.TarFile, destination: Path) -> None:
    destination.mkdir(parents=True, exist_ok=True)
    resolved_destination = destination.resolve()
    for member in archive.getmembers():
        if not member.name.startswith("package/"):
            continue
        relative = member.name.removeprefix("package/")
        if not relative:
            continue
        target = (resolved_destination / relative).resolve()
        if target != resolved_destination and resolved_destination not in target.parents:
            raise ValueError(f"archive member escapes destination: {member.name}")
        if member.isdir():
            target.mkdir(parents=True, exist_ok=True)
        elif member.isfile():
            target.parent.mkdir(parents=True, exist_ok=True)
            extracted = archive.extractfile(member)
            if extracted is None:
                continue
            with extracted, target.open("wb") as output:
                shutil.copyfileobj(extracted, output)
        elif member.issym() or member.islnk():
            raise ValueError(f"archive contains unsupported link member: {member.name}")


def pack_and_inspect(
    directory: Path,
    pack_dir: Path,
    cache_dir: Path,
    shared_root: Path | None,
) -> PackedPackage:
    pack_dir.mkdir(parents=True, exist_ok=True)
    cache_dir.mkdir(parents=True, exist_ok=True)
    environment = {**os.environ, "npm_config_cache": str(cache_dir)}
    result = run_process(
        ["npm", "pack", "--json", "--ignore-scripts", "--pack-destination", str(pack_dir)],
        cwd=directory,
        env=environment,
        check=True,
        capture_output=True,
        text=True,
    )
    filename = packed_filename(result.stdout, directory)
    archive_path = pack_dir / filename
    with tarfile.open(archive_path, "r:gz") as archive:
        manifest_file = archive.extractfile("package/package.json")
        if manifest_file is None:
            raise ValueError(f"{directory}: npm archive has no package.json")
        package = json.load(manifest_file)
        validate_manifest_dependencies(package)
        name = str(package["name"])
        if shared_root is not None:
            installed = shared_root / "node_modules" / Path(*name.split("/"))
            extract_archive(archive, installed)
    dependencies = package.get("dependencies")
    deps = dict(dependencies) if isinstance(dependencies, dict) else {}
    return PackedPackage(
        directory=directory,
        name=name,
        dependencies=deps,
        export_args=packed_exports_args(package),
    )


def check_package(directory: Path) -> None:
    with tempfile.TemporaryDirectory(prefix="baukit-npm-pack-") as temporary:
        temp_path = Path(temporary)
        pack_and_inspect(directory, temp_path / "pack", temp_path / "npm-cache", None)


def resolve_local_dependency(package_dir: Path, name: str) -> Path | None:
    if name.startswith("@baukit/"):
        sibling = package_dir.parent / name.removeprefix("@baukit/")
        if (sibling / "package.json").is_file():
            return sibling.resolve()
    for parent in (package_dir, *package_dir.parents):
        candidate = parent / "node_modules" / Path(*name.split("/"))
        if (candidate / "package.json").is_file():
            return candidate.resolve()
    return None


def link_runtime_dependencies(packages: list[PackedPackage], shared_root: Path) -> None:
    node_modules = shared_root / "node_modules"
    for package in packages:
        if package.export_args is None or "--load" not in package.export_args:
            continue
        for dep_name in package.dependencies:
            target = node_modules / Path(*dep_name.split("/"))
            if target.exists() or target.is_symlink():
                continue
            source = resolve_local_dependency(package.directory, dep_name)
            if source is None:
                raise ValueError(f"{package.name}: runtime dependency {dep_name} is not installed")
            target.parent.mkdir(parents=True, exist_ok=True)
            target.symlink_to(source, target_is_directory=True)


def verify_packed_exports(package: PackedPackage, shared_root: Path, script_path: Path) -> None:
    if package.export_args is None:
        raise ValueError(f"{package.name}: missing packed export arguments")
    result = run_process(
        [
            "node",
            str(script_path),
            "--shared-node-modules",
            str(shared_root),
            *package.export_args,
        ],
        cwd=package.directory,
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        detail = (result.stderr or result.stdout).strip()
        raise ValueError(f"{package.name}: packed exports check failed: {detail}")


def check_packages(
    directories: list[Path],
    *,
    verify_exports: bool = True,
    max_workers: int | None = None,
) -> tuple[int, int]:
    resolved = [directory.resolve() for directory in directories]
    if not resolved:
        return (0, 0)
    workers = worker_count(len(resolved), max_workers)
    script_path = ROOT / "typescript/scripts/test-packed-exports.mjs"
    with tempfile.TemporaryDirectory(prefix="baukit-npm-pack-") as temporary:
        temp_path = Path(temporary)
        shared_root = temp_path / "shared" if verify_exports else None
        packed_by_index: dict[int, PackedPackage] = {}
        pack_errors: list[tuple[int, str]] = []
        with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as executor:
            futures = {
                executor.submit(
                    pack_and_inspect,
                    directory,
                    temp_path / f"pack-{index}",
                    temp_path / f"npm-cache-{index}",
                    shared_root,
                ): index
                for index, directory in enumerate(resolved)
            }
            for future in concurrent.futures.as_completed(futures):
                index = futures[future]
                try:
                    packed_by_index[index] = future.result()
                except (
                    OSError,
                    ValueError,
                    subprocess.CalledProcessError,
                    tarfile.TarError,
                ) as error:
                    pack_errors.append((index, str(error)))
        if pack_errors:
            pack_errors.sort(key=lambda item: item[0])
            raise ValueError("\n".join(message for _, message in pack_errors))

        packed = [packed_by_index[index] for index in range(len(resolved))]
        export_targets = [
            package for package in packed if verify_exports and package.export_args is not None
        ]
        if export_targets and shared_root is not None and script_path.is_file():
            link_runtime_dependencies(export_targets, shared_root)
            export_errors: list[tuple[int, str]] = []
            with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as executor:
                export_futures = {
                    executor.submit(verify_packed_exports, package, shared_root, script_path): index
                    for index, package in enumerate(export_targets)
                }
                for future in concurrent.futures.as_completed(export_futures):
                    index = export_futures[future]
                    try:
                        future.result()
                    except (OSError, ValueError, subprocess.CalledProcessError) as error:
                        export_errors.append((index, str(error)))
            if export_errors:
                export_errors.sort(key=lambda item: item[0])
                raise ValueError("\n".join(message for _, message in export_errors))
        return (len(packed), len(export_targets))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("packages", nargs="*", type=Path)
    parser.add_argument(
        "--skip-exports",
        action="store_true",
        help="Skip packed export verification after checking dependency specifiers.",
    )
    parser.add_argument(
        "--jobs",
        type=int,
        default=None,
        help="Maximum parallel pack and export verification workers.",
    )
    args = parser.parse_args()
    directories = args.packages or [path.parent for path in typescript_manifests(ROOT).values()]
    try:
        checked_packages, checked_exports = check_packages(
            directories,
            verify_exports=not args.skip_exports,
            max_workers=args.jobs,
        )
    except (OSError, ValueError, subprocess.CalledProcessError, tarfile.TarError) as error:
        parser.exit(1, f"npm dependency check failed: {error}\n")
    note(f"checked {checked_packages} packed packages")
    if checked_exports:
        note(f"checked {checked_exports} packed export suites")
    print(f"Checked npm dependency specifiers in {checked_packages} packed packages")
    if checked_exports:
        print(f"Verified packed exports in {checked_exports} packages")


if __name__ == "__main__":
    main()
