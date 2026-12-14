#!/usr/bin/env python3
"""Assert that every component belongs to the same baukit release train."""

from __future__ import annotations

import argparse
import json
import re
import sys
import tomllib
from pathlib import Path

from cli_install import PREFIX, SUFFIX
from release_packages import typescript_manifests
from step_count import note

ROOT = Path(__file__).resolve().parents[1]
RELEASE_TRAIN_GROUP = "baukit-release-train"
INSTALL_DOCS = ("README.md", "cli/README.md")
INSTALL_TAG = re.compile(re.escape(PREFIX) + r"(\d+\.\d+\.\d+)" + re.escape(SUFFIX))
CRATE_SNIPPET = re.compile(
    r'^(baukit-[a-z-]+)\s*=\s*\{[^}\n]*\bversion\s*=\s*"([^"]+)"', re.MULTILINE
)
COMPATIBILITY_MATRIX = "docs/platform/compatibility-matrix.md"
MATRIX_RELEASE = re.compile(r"^\| Baukit \| ([^ |]+) \|", re.MULTILINE)


def fail(message: str) -> None:
    print(f"version coherence error: {message}", file=sys.stderr)
    raise SystemExit(1)


def changeset_problems(config: dict, package_names: set[str]) -> list[str]:
    groups = config.get("fixed", [])
    if len(groups) != 1:
        return ["typescript/.changeset/config.json must define one fixed group"]
    group = groups[0]
    listed = set(group)
    problems = [
        f"TypeScript package {name} is missing from the Changesets fixed group"
        for name in sorted(package_names - listed)
    ]
    problems += [
        f"Changesets fixed group lists {name}, which is not a TypeScript package"
        for name in sorted(listed - package_names)
    ]
    if len(group) != len(listed):
        problems.append("Changesets fixed group contains duplicate packages")
    return problems


def release_plz_problems(release_plz: dict, crate_names: set[str]) -> list[str]:
    """Returns every mismatch between release-plz packages and workspace crates."""
    packages = release_plz.get("package", [])
    listed = {package.get("name") for package in packages}
    problems = [
        f"workspace crate {name} is missing from rust/release-plz.toml"
        for name in sorted(crate_names - listed)
    ]
    problems += [
        f"rust/release-plz.toml lists {name}, which is not a workspace crate"
        for name in sorted(listed - crate_names, key=str)
    ]
    for package in packages:
        if package.get("version_group") != RELEASE_TRAIN_GROUP:
            problems.append(
                f"rust/release-plz.toml package {package.get('name')} must set "
                f'version_group = "{RELEASE_TRAIN_GROUP}"'
            )
        if package.get("publish") is not False:
            problems.append(
                f"rust/release-plz.toml package {package.get('name')} must set publish = false"
            )
    return problems


def load_toml(relative_path: str) -> dict:
    with (ROOT / relative_path).open("rb") as manifest:
        return tomllib.load(manifest)


def check_rust_workspace() -> str:
    rust_workspace = load_toml("rust/Cargo.toml")["workspace"]
    rust_version = rust_workspace["package"]["version"]
    if rust_workspace["package"].get("license") != "MIT":
        fail("rust/Cargo.toml must declare the MIT license for the workspace")

    for name, dependency in rust_workspace["dependencies"].items():
        if not name.startswith("baukit-") or not isinstance(dependency, dict):
            continue
        dependency_version = dependency.get("version", "").removeprefix("=")
        if dependency_version != rust_version:
            fail(
                f"workspace dependency {name} requires {dependency.get('version')!r}, "
                f"expected ={rust_version}"
            )
    return rust_version


def crate_version(path: Path, rust_version: str) -> tuple[str, str]:
    with path.open("rb") as manifest:
        manifest_data = tomllib.load(manifest)
    package = manifest_data["package"]
    if package.get("publish") is False:
        fail(f"{package['name']} is published to crates.io; drop its publish flag")
    # A dev-dependency on a sibling crate must stay path-only. Carrying a
    # version makes cargo resolve it against the registry when packaging,
    # which the crates form a cycle through and no publish order can satisfy.
    for name, dependency in manifest_data.get("dev-dependencies", {}).items():
        if not name.startswith("baukit-") or not isinstance(dependency, dict):
            continue
        if "version" in dependency or dependency.get("workspace") is True:
            fail(
                f"{package['name']} dev-depends on {name} with a version; "
                "use a path-only dependency so cargo package can strip it"
            )
    version = package["version"]
    if isinstance(version, dict) and version.get("workspace") is True:
        version = rust_version
    if not isinstance(version, str):
        fail(f"cannot resolve the version in {path.relative_to(ROOT)}")
    return package["name"], version


def check_rust_crates(rust_version: str) -> int:
    crate_versions = dict(
        crate_version(path, rust_version)
        for path in sorted((ROOT / "rust/crates").glob("*/Cargo.toml"))
    )

    problems = release_plz_problems(load_toml("rust/release-plz.toml"), set(crate_versions))
    if problems:
        fail("; ".join(problems))

    bad_crates = {
        name: version for name, version in crate_versions.items() if version != rust_version
    }
    if bad_crates:
        fail(f"Rust crates differ from workspace version {rust_version}: {bad_crates}")

    cli_version = load_toml("cli/Cargo.toml")["package"]["version"]
    if cli_version != rust_version:
        fail(f"Rust is {rust_version}, but the CLI is {cli_version}")
    return len(crate_versions)


def links_local_package(path: Path, dependency: str, requirement: str) -> bool:
    linked_package = (path.parent / requirement.removeprefix("file:")).resolve()
    linked_manifest = linked_package / "package.json"
    if not linked_manifest.is_file():
        return False
    return json.loads(linked_manifest.read_text()).get("name") == dependency


def allowed_dev_requirement(path: Path, dependency: str, requirement: str) -> bool:
    if requirement == "workspace:*":
        return True
    return requirement.startswith("file:") and links_local_package(path, dependency, requirement)


def check_baukit_requirements(name: str, path: Path, package: dict, rust_version: str) -> None:
    for dependency_group in (
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ):
        for dependency, requirement in package.get(dependency_group, {}).items():
            if not dependency.startswith("@baukit/"):
                continue
            if dependency_group == "devDependencies" and allowed_dev_requirement(
                path, dependency, requirement
            ):
                continue
            if requirement != f"^{rust_version}":
                fail(
                    f"{name} {dependency_group} requires {dependency} "
                    f"at {requirement!r}, expected ^{rust_version}"
                )


def typescript_package_version(name: str, path: Path, rust_version: str) -> str:
    package = json.loads(path.read_text())
    if package.get("private") is not None:
        fail(f"{name} is published publicly; drop its private flag")
    if package.get("publishConfig", {}).get("access") != "public":
        fail(f'{name} must set publishConfig.access to "public"')
    if package.get("license") != "MIT":
        fail(f"{name} must declare the MIT license")
    check_baukit_requirements(name, path, package, rust_version)
    return package["version"]


def check_typescript_packages(rust_version: str) -> int:
    manifests = typescript_manifests(ROOT)
    changeset_config = json.loads((ROOT / "typescript/.changeset/config.json").read_text())
    problems = changeset_problems(changeset_config, set(manifests))
    if problems:
        fail("; ".join(problems))

    package_versions = {
        name: typescript_package_version(name, path, rust_version)
        for name, path in manifests.items()
    }
    if not package_versions:
        fail("no @baukit/* TypeScript packages were found")
    ts_versions = set(package_versions.values())
    if len(ts_versions) != 1:
        fail(f"TypeScript packages do not share one version: {package_versions}")
    ts_version = ts_versions.pop()
    if ts_version != rust_version:
        fail(f"Rust is {rust_version}, but TypeScript is {ts_version}")
    return len(package_versions)


def check_templates(rust_version: str) -> None:
    template_file = ROOT / "templates/VERSION"
    if not template_file.exists():
        return
    template_version = template_file.read_text().strip()
    if template_version != rust_version:
        fail(f"Rust is {rust_version}, but templates/VERSION is {template_version}")


def chart_values(path: Path) -> dict[str, str]:
    values: dict[str, str] = {}
    for line in path.read_text().splitlines():
        if line.startswith(("version:", "appVersion:")):
            key, value = line.split(":", 1)
            values[key] = value.strip().strip('"')
    return values


def chart_problems(root: Path, rust_version: str) -> tuple[int, list[str]]:
    """Return the chart count and every chart off the train or not bumped by release-train.sh."""
    train_script = (root / "scripts/release-train.sh").read_text()
    problems = []
    charts = [
        path
        for path in sorted((root / "deploy").glob("**/Chart.yaml"))
        if ".local-state" not in path.parts
    ]
    for path in charts:
        relative = path.relative_to(root)
        values = chart_values(path)
        chart_version = values.get("version", "")
        app_version = values.get("appVersion", "")
        if chart_version != rust_version or app_version != rust_version:
            problems.append(
                f"Rust is {rust_version}, but {relative} has "
                f"version {chart_version!r} and appVersion {app_version!r}"
            )
        if str(relative) not in train_script:
            problems.append(f"scripts/release-train.sh does not bump {relative}")
    return len(charts), problems


def check_charts(rust_version: str) -> int:
    chart_count, problems = chart_problems(ROOT, rust_version)
    if problems:
        fail("; ".join(problems))
    return chart_count


LOCKFILE_SKIPPED_PARTS = {
    ".generated-fixture",
    ".generated-native-fixture",
    ".local-state",
    ".release-diff",
    "node_modules",
    "target",
    "templates",
}


def train_crate_names(root: Path) -> set[str]:
    manifests = [*root.glob("rust/crates/*/Cargo.toml"), root / "cli/Cargo.toml"]
    names = set()
    for manifest in manifests:
        if manifest.exists():
            with manifest.open("rb") as handle:
                names.add(tomllib.load(handle)["package"]["name"])
    return names


def lockfile_problems(root: Path, rust_version: str) -> tuple[int, list[str]]:
    """Return the lockfile count and every train crate a Cargo.lock pins off the train."""
    train_crates = train_crate_names(root)
    problems = []
    lockfiles = [
        path
        for path in sorted(root.glob("**/Cargo.lock"))
        if not LOCKFILE_SKIPPED_PARTS.intersection(path.relative_to(root).parts)
    ]
    for path in lockfiles:
        with path.open("rb") as handle:
            packages = tomllib.load(handle).get("package", [])
        for package in packages:
            name = package.get("name", "")
            if name not in train_crates or "source" in package:
                continue
            if package.get("version") != rust_version:
                problems.append(
                    f"Rust is {rust_version}, but {path.relative_to(root)} pins "
                    f"{name} {package.get('version')}"
                )
    return len(lockfiles), problems


def unversioned_dependencies(manifest: dict) -> list[str]:
    tables = [manifest.get("dependencies", {}), manifest.get("build-dependencies", {})]
    for target in manifest.get("target", {}).values():
        tables += [target.get("dependencies", {}), target.get("build-dependencies", {})]
    return [
        name
        for table in tables
        for name, dependency in table.items()
        if name.startswith("baukit-")
        and isinstance(dependency, dict)
        and "version" not in dependency
        and dependency.get("workspace") is not True
    ]


def package_problems(root: Path) -> list[str]:
    """Return every workspace dependency that `cargo package --workspace` cannot package."""
    problems = []
    for path in sorted(root.glob("rust/crates/**/Cargo.toml")):
        if LOCKFILE_SKIPPED_PARTS.intersection(path.relative_to(root).parts):
            continue
        with path.open("rb") as handle:
            manifest = tomllib.load(handle)
        problems += [
            f"{path.relative_to(root)} depends on {name} without a version; "
            "use workspace = true so cargo package can verify it"
            for name in unversioned_dependencies(manifest)
        ]
    return problems


def check_packaging() -> None:
    problems = package_problems(ROOT)
    if problems:
        fail("; ".join(problems))


def check_lockfiles(rust_version: str) -> None:
    _, problems = lockfile_problems(ROOT, rust_version)
    if problems:
        fail("; ".join(problems))


def install_tag_problems(root: Path, version: str) -> list[str]:
    problems = []
    for relative in INSTALL_DOCS:
        tags = INSTALL_TAG.findall((root / relative).read_text(encoding="utf-8"))
        if not tags:
            problems.append(f"{relative} has no `--tag v{version}` install line")
        problems.extend(
            f"{relative} installs --tag v{tag}, expected v{version}"
            for tag in tags
            if tag != version
        )
    return problems


def crate_snippets(root: Path) -> set[tuple[str, str, str]]:
    return {
        (path.relative_to(root).as_posix(), name, requirement)
        for path in sorted(root.glob("rust/crates/*/README.md"))
        for name, requirement in CRATE_SNIPPET.findall(path.read_text(encoding="utf-8"))
    }


def crate_snippet_problems(root: Path, version: str) -> list[str]:
    train = ".".join(version.split(".")[:2])
    return [
        f'{path} pins {name} = "{requirement}", expected "{train}"'
        for path, name, requirement in sorted(crate_snippets(root))
        if requirement != train
    ]


def matrix_problems(root: Path, version: str) -> list[str]:
    match = MATRIX_RELEASE.search((root / COMPATIBILITY_MATRIX).read_text(encoding="utf-8"))
    if match is None:
        return [f"{COMPATIBILITY_MATRIX} has no Baukit row in its baseline table"]
    if match.group(1) != version:
        return [f"{COMPATIBILITY_MATRIX} Baukit row reads {match.group(1)}, expected {version}"]
    return []


def check_docs(rust_version: str) -> None:
    problems = [
        *install_tag_problems(ROOT, rust_version),
        *crate_snippet_problems(ROOT, rust_version),
        *matrix_problems(ROOT, rust_version),
    ]
    if problems:
        fail("; ".join(problems))


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--tag",
        help="also require a tag of the form vX.Y.Z to match the train",
    )
    args = parser.parse_args()

    rust_version = check_rust_workspace()
    crate_count = check_rust_crates(rust_version)
    package_count = check_typescript_packages(rust_version)
    check_templates(rust_version)
    chart_count = check_charts(rust_version)
    check_lockfiles(rust_version)
    check_packaging()
    check_docs(rust_version)

    if args.tag:
        expected_tag = f"v{rust_version}"
        if args.tag != expected_tag:
            fail(f"tag is {args.tag}, expected {expected_tag}")

    note(f"checked {crate_count} crates")
    note(f"checked {package_count} TypeScript packages")
    note(f"checked {chart_count} charts")
    print(
        f"baukit release train {rust_version} is coherent "
        f"({crate_count} crates, CLI, {package_count} packages, "
        f"{chart_count} charts)"
    )


if __name__ == "__main__":
    main()
