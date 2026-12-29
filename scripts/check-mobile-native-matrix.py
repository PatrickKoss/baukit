#!/usr/bin/env python3
"""Verify native-dependency and Expo plugin invariants across mobile auth providers."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import signal
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

from process_runner import run_process
from step_count import note

ROOT = Path(__file__).resolve().parents[1]
FIXTURE_NAME = "fixture"
PROVIDERS: dict[str, tuple[str, ...]] = {
    "none": (),
    "oidc": ("--auth", "oidc"),
    "workos": ("--auth", "workos"),
    "clerk": ("--auth", "clerk"),
}
AUTH_NATIVE_DEPENDENCIES = frozenset(
    {
        "@baukit/auth-native",
        "@clerk/expo",
        "expo-auth-session",
        "expo-secure-store",
        "expo-web-browser",
    }
)
AUTH_DEPENDENCY_TOKENS = (
    "auth",
    "clerk",
    "oidc",
    "secure-store",
    "web-browser",
    "workos",
)
PREBUILD_COMPARE_FILES = (
    "android/settings.gradle",
    "android/build.gradle",
    "android/app/build.gradle",
    "android/app/src/main/AndroidManifest.xml",
)
LOCAL_NATIVE_FOLDERS = ("plugins", "modules")
PLUGINS_START_RE = re.compile(r"\bplugins\s*:\s*\[")


@dataclass(frozen=True)
class ProviderNativeSurface:
    provider: str
    mobile_dir: Path
    dependencies: dict[str, str]
    autolinking: dict[str, object]
    plugins: tuple[str, ...]
    local_native_files: dict[str, str]
    privacy_manifest: str | None


def strip_ts_comments(source: str) -> str:
    """Strip // and /* */ comments from TypeScript source while preserving string literals."""
    output: list[str] = []
    index = 0
    length = len(source)
    quote: str | None = None
    while index < length:
        char = source[index]
        nxt = source[index + 1] if index + 1 < length else ""
        if quote is not None:
            output.append(char)
            if char == "\\" and index + 1 < length:
                output.append(nxt)
                index += 2
                continue
            if char == quote:
                quote = None
            index += 1
            continue
        if char in ("'", '"', "`"):
            quote = char
            output.append(char)
            index += 1
            continue
        if char == "/" and nxt == "/":
            index += 2
            while index < length and source[index] != "\n":
                index += 1
            continue
        if char == "/" and nxt == "*":
            end = source.find("*/", index + 2)
            if end == -1:
                raise ValueError("unterminated block comment in app.config.ts")
            index = end + 2
            continue
        output.append(char)
        index += 1
    return "".join(output)


def extract_plugins_array(source: str) -> str:
    """Return the interior text of the `plugins: [...]` array literal in app.config.ts."""
    stripped = strip_ts_comments(source)
    match = PLUGINS_START_RE.search(stripped)
    if match is None:
        raise ValueError("app.config.ts is missing a `plugins: [...]` array")
    start = match.end()
    depth = 1
    quote: str | None = None
    index = start
    length = len(stripped)
    while index < length:
        char = stripped[index]
        if quote is not None:
            if char == "\\" and index + 1 < length:
                index += 2
                continue
            if char == quote:
                quote = None
            index += 1
            continue
        if char in ("'", '"', "`"):
            quote = char
        elif char == "[":
            depth += 1
        elif char == "]":
            depth -= 1
            if depth == 0:
                return stripped[start:index]
        index += 1
    raise ValueError("unterminated `plugins: [...]` array in app.config.ts")


def split_top_level_items(body: str) -> tuple[str, ...]:
    """Split top-level comma-separated JS array entries and normalize whitespace."""
    items: list[str] = []
    current: list[str] = []
    depth = 0
    quote: str | None = None
    index = 0
    length = len(body)
    while index < length:
        char = body[index]
        if quote is not None:
            current.append(char)
            if char == "\\" and index + 1 < length:
                current.append(body[index + 1])
                index += 2
                continue
            if char == quote:
                quote = None
            index += 1
            continue
        if char in ("'", '"', "`"):
            quote = char
            current.append(char)
        elif char in "([{":
            depth += 1
            current.append(char)
        elif char in ")]}":
            depth -= 1
            current.append(char)
        elif char == "," and depth == 0:
            normalized = " ".join("".join(current).split())
            if normalized:
                items.append(normalized)
            current = []
        else:
            current.append(char)
        index += 1
    trailing = " ".join("".join(current).split())
    if trailing:
        items.append(trailing)
    return tuple(items)


def extract_config_plugins(app_config_path: Path) -> tuple[str, ...]:
    source = app_config_path.read_text(encoding="utf-8")
    return split_top_level_items(extract_plugins_array(source))


def hash_local_native_files(mobile_dir: Path) -> dict[str, str]:
    """Hash the app's config plugins and Expo modules, without what Gradle writes into a module."""
    gradle_output = set(mobile_dir.glob("modules/*/android/build"))
    return {
        path.relative_to(mobile_dir).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
        for folder in LOCAL_NATIVE_FOLDERS
        for path in sorted((mobile_dir / folder).rglob("*"))
        if path.is_file() and gradle_output.isdisjoint(path.parents)
    }


def read_native_surface(provider: str, mobile_dir: Path) -> ProviderNativeSurface:
    package_path = mobile_dir / "package.json"
    app_config_path = mobile_dir / "app.config.ts"
    manifest = json.loads(package_path.read_text(encoding="utf-8"))
    dependencies = dict(manifest.get("dependencies", {}))
    expo_section = manifest.get("expo", {})
    autolinking = (
        dict(expo_section.get("autolinking", {})) if isinstance(expo_section, dict) else {}
    )
    plugins = extract_config_plugins(app_config_path)
    local_native_files = hash_local_native_files(mobile_dir)
    privacy_path = mobile_dir / "privacy-manifest.json"
    privacy_manifest = privacy_path.read_text(encoding="utf-8") if privacy_path.is_file() else None
    return ProviderNativeSurface(
        provider=provider,
        mobile_dir=mobile_dir,
        dependencies=dependencies,
        autolinking=autolinking,
        plugins=plugins,
        local_native_files=local_native_files,
        privacy_manifest=privacy_manifest,
    )


def is_auth_dependency(name: str) -> bool:
    if name in AUTH_NATIVE_DEPENDENCIES:
        return True
    lowered = name.lower()
    return any(token in lowered for token in AUTH_DEPENDENCY_TOKENS)


def compare_dependency_subset(
    small: ProviderNativeSurface, large: ProviderNativeSurface, *, strict: bool
) -> list[str]:
    problems: list[str] = []
    extra = sorted(set(small.dependencies) - set(large.dependencies))
    if extra:
        problems.append(
            f"{small.provider} has dependencies missing from {large.provider}: {', '.join(extra)}"
        )
    mismatched = sorted(
        f"{name} ({small.dependencies[name]} != {large.dependencies[name]})"
        for name in set(small.dependencies) & set(large.dependencies)
        if small.dependencies[name] != large.dependencies[name]
    )
    if mismatched:
        problems.append(
            f"{small.provider} and {large.provider} disagree on dependency versions: "
            f"{', '.join(mismatched)}"
        )
    if strict and not (set(large.dependencies) - set(small.dependencies)):
        problems.append(
            f"{large.provider} must be a strict dependency superset of {small.provider}"
        )
    return problems


def compare_plugin_subset(
    small: ProviderNativeSurface, large: ProviderNativeSurface, *, strict: bool
) -> list[str]:
    problems: list[str] = []
    extra = sorted(set(small.plugins) - set(large.plugins))
    if extra:
        problems.append(
            f"{small.provider} has Expo plugins missing from {large.provider}: {', '.join(extra)}"
        )
    if strict and not (set(large.plugins) - set(small.plugins)):
        problems.append(f"{large.provider} must be a strict plugin superset of {small.provider}")
    extra_files = sorted(set(small.local_native_files) - set(large.local_native_files))
    if extra_files:
        problems.append(
            f"{small.provider} has local plugin or module files missing from {large.provider}: "
            f"{', '.join(extra_files)}"
        )
    changed_files = sorted(
        name
        for name in set(small.local_native_files) & set(large.local_native_files)
        if small.local_native_files[name] != large.local_native_files[name]
    )
    if changed_files:
        problems.append(
            f"{small.provider} and {large.provider} differ in local plugin or module files: "
            f"{', '.join(changed_files)}"
        )
    return problems


def check_workos_equals_oidc(
    oidc: ProviderNativeSurface, workos: ProviderNativeSurface
) -> list[str]:
    problems: list[str] = []
    if workos.dependencies != oidc.dependencies:
        only_workos = sorted(set(workos.dependencies) - set(oidc.dependencies))
        only_oidc = sorted(set(oidc.dependencies) - set(workos.dependencies))
        changed = sorted(
            f"{name} ({workos.dependencies[name]} != {oidc.dependencies[name]})"
            for name in set(workos.dependencies) & set(oidc.dependencies)
            if workos.dependencies[name] != oidc.dependencies[name]
        )
        details = []
        if only_workos:
            details.append(f"only in workos: {', '.join(only_workos)}")
        if only_oidc:
            details.append(f"only in oidc: {', '.join(only_oidc)}")
        if changed:
            details.append(f"version mismatch: {', '.join(changed)}")
        problems.append(f"workos dependencies differ from oidc ({'; '.join(details)})")
    if workos.autolinking != oidc.autolinking:
        problems.append("workos expo.autolinking differs from oidc")
    if workos.plugins != oidc.plugins:
        problems.append(
            f"workos Expo plugins differ from oidc: workos={list(workos.plugins)!r} "
            f"oidc={list(oidc.plugins)!r}"
        )
    if workos.local_native_files != oidc.local_native_files:
        problems.append("workos local plugin or module files differ from oidc")
    if workos.privacy_manifest != oidc.privacy_manifest:
        problems.append("workos privacy-manifest.json differs from oidc")
    return problems


def verify_matrix(surfaces: dict[str, ProviderNativeSurface]) -> list[str]:
    missing = sorted(set(PROVIDERS) - set(surfaces))
    if missing:
        return [f"missing mobile native matrix providers: {', '.join(missing)}"]
    none = surfaces["none"]
    oidc = surfaces["oidc"]
    workos = surfaces["workos"]
    clerk = surfaces["clerk"]
    problems: list[str] = []
    problems.extend(check_workos_equals_oidc(oidc, workos))
    problems.extend(compare_dependency_subset(none, oidc, strict=True))
    problems.extend(compare_plugin_subset(none, oidc, strict=False))
    if none.autolinking != oidc.autolinking:
        problems.append("none expo.autolinking differs from oidc")
    auth_in_none = sorted(dep for dep in none.dependencies if is_auth_dependency(dep))
    if auth_in_none:
        problems.append(
            f"none must have zero auth native modules, found: {', '.join(auth_in_none)}"
        )
    for base in (none, oidc, workos):
        problems.extend(compare_dependency_subset(base, clerk, strict=True))
        problems.extend(compare_plugin_subset(base, clerk, strict=True))
    if clerk.autolinking != oidc.autolinking:
        problems.append("clerk expo.autolinking differs from oidc")
    return problems


def resolve_mobile_dir(provider_root: Path) -> Path:
    for candidate in (
        provider_root / FIXTURE_NAME / "mobile",
        provider_root / "mobile",
        provider_root,
    ):
        if (candidate / "package.json").is_file() and (candidate / "app.config.ts").is_file():
            return candidate
    raise FileNotFoundError(f"no mobile package.json and app.config.ts found under {provider_root}")


def generate_fixtures(
    cli_path: Path,
    output_root: Path,
    baukit_path: Path,
    *,
    skip_lockfiles: bool = True,
) -> dict[str, Path]:
    mobile_dirs: dict[str, Path] = {}
    for provider, flags in PROVIDERS.items():
        destination = output_root / provider
        destination.mkdir(parents=True, exist_ok=True)
        command = [
            str(cli_path),
            "new",
            FIXTURE_NAME,
            "--mobile",
            *flags,
            *(("--skip-lockfiles",) if skip_lockfiles else ()),
            "--dir",
            str(destination),
            "--baukit-path",
            str(baukit_path),
        ]
        result = run_process(command, capture_output=True, text=True)
        if result.returncode != 0:
            raise RuntimeError(
                f"baukit new failed for provider '{provider}' (exit {result.returncode}):\n"
                f"{result.stdout}{result.stderr}"
            )
        mobile_dirs[provider] = destination / FIXTURE_NAME / "mobile"
    return mobile_dirs


def evaluated_expo_plugins(mobile_dir: Path) -> list[object]:
    script = (
        "const { getConfig } = require('expo/config');"
        "const { exp } = getConfig(process.cwd(), { skipSDKVersionRequirement: true });"
        "console.log(JSON.stringify(exp.plugins ?? []));"
    )
    environment = {**os.environ, "BAUKIT_QA_BUILD": "1", "CI": "1"}
    result = run_process(
        ["node", "-e", script],
        cwd=mobile_dir,
        env=environment,
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise RuntimeError(
            f"expo/config evaluation failed in {mobile_dir}:\n{result.stdout}{result.stderr}"
        )
    return json.loads(result.stdout)


def _prebuild_one_provider(
    provider: str,
    surface: ProviderNativeSurface,
    prebuild_env: dict[str, str],
    *,
    install_missing: bool,
) -> tuple[list[str], list[str] | None]:
    expo_bin = surface.mobile_dir / "node_modules/.bin/expo"
    if not expo_bin.is_file():
        if not install_missing:
            return [
                f"{provider}: {expo_bin} is missing (pass --with-prebuild without "
                "--no-install, or install node_modules first)"
            ], None
        install = run_process(
            [
                "corepack",
                "pnpm",
                "--dir",
                str(surface.mobile_dir),
                "install",
                "--frozen-lockfile",
            ],
            capture_output=True,
            text=True,
        )
        if install.returncode != 0:
            return [f"{provider}: pnpm install failed:\n{install.stdout}{install.stderr}"], None

    prebuild = run_process(
        [str(expo_bin), "prebuild", "--clean", "--platform", "android", "--no-install"],
        cwd=surface.mobile_dir,
        env=prebuild_env,
        capture_output=True,
        text=True,
    )
    if prebuild.returncode != 0:
        return [f"{provider}: expo prebuild failed:\n{prebuild.stdout}{prebuild.stderr}"], None

    problems: list[str] = []
    data_protection = run_process(
        ["node", "scripts/check-data-protection.mjs", "android"],
        cwd=surface.mobile_dir,
        env=prebuild_env,
        capture_output=True,
        text=True,
    )
    if data_protection.returncode != 0:
        problems.append(
            f"{provider}: check-data-protection.mjs failed:\n"
            f"{data_protection.stdout}{data_protection.stderr}"
        )
    plugins = [
        json.dumps(plugin, sort_keys=True) for plugin in evaluated_expo_plugins(surface.mobile_dir)
    ]
    return problems, plugins


def _verify_evaluated_prebuild(
    surfaces: dict[str, ProviderNativeSurface], evaluated: dict[str, list[str]]
) -> list[str]:
    problems: list[str] = []
    if evaluated["workos"] != evaluated["oidc"]:
        problems.append("evaluated Expo config plugins differ between workos and oidc")
    if not set(evaluated["none"]).issubset(evaluated["oidc"]):
        problems.append("evaluated Expo config plugins for none are not a subset of oidc")
    if not set(evaluated["oidc"]).issubset(evaluated["clerk"]) or not (
        set(evaluated["clerk"]) - set(evaluated["oidc"])
    ):
        problems.append("evaluated Expo config plugins for clerk are not a strict superset")
    for rel_path in PREBUILD_COMPARE_FILES:
        oidc_file = surfaces["oidc"].mobile_dir / rel_path
        workos_file = surfaces["workos"].mobile_dir / rel_path
        if not oidc_file.is_file() or not workos_file.is_file():
            problems.append(f"missing prebuilt Android file {rel_path} for oidc or workos")
        elif oidc_file.read_bytes() != workos_file.read_bytes():
            problems.append(f"prebuilt {rel_path} differs between workos and oidc")
    return problems


def run_prebuild_checks(
    surfaces: dict[str, ProviderNativeSurface], *, install_missing: bool
) -> list[str]:
    problems: list[str] = []
    evaluated: dict[str, list[str]] = {}
    prebuild_env = {**os.environ, "BAUKIT_QA_BUILD": "1", "CI": "1"}
    for provider, surface in surfaces.items():
        provider_problems, plugins = _prebuild_one_provider(
            provider, surface, prebuild_env, install_missing=install_missing
        )
        problems.extend(provider_problems)
        if plugins is not None:
            evaluated[provider] = plugins
    if set(evaluated) == set(PROVIDERS):
        problems.extend(_verify_evaluated_prebuild(surfaces, evaluated))
    return problems


def default_cli_path() -> Path:
    configured = os.environ.get("BAUKIT_CLI")
    if configured:
        return Path(configured)
    return ROOT / "cli/target/debug/baukit"


def install_termination_handlers() -> None:
    def _handle(signum: int, _frame: object) -> None:
        raise SystemExit(128 + signum)

    signal.signal(signal.SIGTERM, _handle)
    signal.signal(signal.SIGINT, _handle)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Check native dependency and Expo config plugin invariants across the four mobile "
            "auth providers (none, oidc, workos, clerk)."
        )
    )
    parser.add_argument(
        "--cli",
        type=Path,
        default=default_cli_path(),
        help=(
            "Path to the built baukit CLI binary "
            "(defaults to $BAUKIT_CLI or cli/target/debug/baukit)."
        ),
    )
    parser.add_argument(
        "--fixtures-dir",
        type=Path,
        default=None,
        help="Inspect pre-generated provider directories under DIR/{none,oidc,workos,clerk}.",
    )
    parser.add_argument(
        "--baukit-path",
        type=Path,
        default=ROOT / "rust",
        help="Path passed to `baukit new --baukit-path` when generating fixtures.",
    )
    parser.add_argument(
        "--with-prebuild",
        action="store_true",
        help=(
            "Also run `expo prebuild --clean --platform android --no-install` and "
            "`check-data-protection.mjs android` on each provider."
        ),
    )
    parser.add_argument(
        "--no-install",
        action="store_true",
        help=(
            "With --with-prebuild, fail instead of running `pnpm install` "
            "when node_modules is absent."
        ),
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    install_termination_handlers()
    args = parse_args(argv)
    if args.fixtures_dir is not None:
        mobile_dirs = {
            provider: resolve_mobile_dir(args.fixtures_dir / provider) for provider in PROVIDERS
        }
        return _check_and_report(
            mobile_dirs, with_prebuild=args.with_prebuild, install_missing=not args.no_install
        )

    cli_path = args.cli
    if not cli_path.is_file():
        print(
            f"baukit CLI not found at {cli_path}; build it with "
            "'cargo build --manifest-path cli/Cargo.toml --bin baukit' or set BAUKIT_CLI",
            file=sys.stderr,
        )
        return 2

    skip_lockfiles = not (args.with_prebuild and not args.no_install)
    with tempfile.TemporaryDirectory(prefix="baukit-mobile-matrix-") as temp_dir:
        mobile_dirs = generate_fixtures(
            cli_path, Path(temp_dir), args.baukit_path, skip_lockfiles=skip_lockfiles
        )
        return _check_and_report(
            mobile_dirs, with_prebuild=args.with_prebuild, install_missing=not args.no_install
        )


def _check_and_report(
    mobile_dirs: dict[str, Path], *, with_prebuild: bool, install_missing: bool
) -> int:
    surfaces = {
        provider: read_native_surface(provider, mobile_dir)
        for provider, mobile_dir in mobile_dirs.items()
    }
    problems = verify_matrix(surfaces)
    if with_prebuild:
        problems.extend(run_prebuild_checks(surfaces, install_missing=install_missing))
    if problems:
        for problem in problems:
            print(f"mobile-native-matrix: {problem}", file=sys.stderr)
        return 1
    note(f"checked {len(PROVIDERS)} mobile native matrix providers")
    print(
        f"mobile-native-matrix: verified {', '.join(PROVIDERS)} "
        f"(workos == oidc, none < oidc with 0 auth modules, clerk strict superset)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
