"""Tests for scripts/check-mobile-native-matrix.py."""

from __future__ import annotations

import importlib.util
import json
import os
import sys
import tempfile
import time
import unittest
from dataclasses import dataclass, field
from pathlib import Path
from unittest import mock

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/check-mobile-native-matrix.py"
EXPECTED_PROVIDER_COUNT = 4
EXIT_FAILURE = 1
EXIT_MISSING_CLI = 2
MAX_END_TO_END_SECONDS = 5.0


def load_module():
    spec = importlib.util.spec_from_file_location("check_mobile_native_matrix", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


BASE_DEPS = {
    "@baukit/data-contracts-expo-sqlite": "0.1.0",
    "expo": "57.0.33",
    "expo-build-properties": "57.0.23",
    "expo-sqlite": "57.0.5",
    "react": "19.2.3",
    "react-native": "0.86.3",
}
AUTH_DEPS = {
    "@baukit/auth-native": "0.1.0",
    "expo-auth-session": "57.0.17",
    "expo-secure-store": "57.0.4",
    "expo-web-browser": "57.0.3",
}
CLERK_EXTRA_DEPS = {
    "@clerk/expo": "4.8.1",
}
BASE_PLUGINS = [
    "...(config.plugins ?? [])",
    "...(isQaBuild ? ['./plugins/with-qa-local-network.cjs'] : [])",
    "['expo-build-properties', { ios: { enableSceneSupport: true } }]",
    "['./plugins/with-data-protection.cjs', { cleartextTraffic: isQaBuild }]",
]
CLERK_PLUGIN = "['@clerk/expo', { appleSignIn: false }]"


@dataclass(frozen=True)
class ProviderSpec:
    dependencies: dict[str, str]
    plugins: list[str]
    autolinking: dict[str, object] = field(
        default_factory=lambda: {"android": {"buildFromSource": ["expo-sqlite"]}}
    )
    plugin_files: dict[str, str] = field(
        default_factory=lambda: {
            "with-data-protection.cjs": "module.exports = (c) => c;\n",
            "with-qa-local-network.cjs": "module.exports = (c) => c;\n",
        }
    )
    module_files: dict[str, str] = field(default_factory=dict)
    privacy_manifest: str | None = '{"NSPrivacyTracking": false}'


def write_provider(root: Path, provider: str, spec: ProviderSpec) -> Path:
    mobile = root / provider / "fixture/mobile"
    mobile.mkdir(parents=True, exist_ok=True)
    manifest = {
        "name": f"{provider}-mobile",
        "dependencies": spec.dependencies,
        "expo": {"autolinking": spec.autolinking},
    }
    (mobile / "package.json").write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    plugin_lines = ",\n    ".join(spec.plugins)
    (mobile / "app.config.ts").write_text(
        f"""
export default ({{ config }}) => ({{
  ...config,
  plugins: [
    // https://docs.expo.dev/versions/v57.0.0/sdk/build-properties/
    {plugin_lines},
  ],
}});
""",
        encoding="utf-8",
    )
    for folder, files in (("plugins", spec.plugin_files), ("modules", spec.module_files)):
        for rel, content in files.items():
            target = mobile / folder / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(content, encoding="utf-8")
    if spec.privacy_manifest is not None:
        (mobile / "privacy-manifest.json").write_text(spec.privacy_manifest, encoding="utf-8")
    return mobile


def write_valid_matrix(root: Path) -> None:
    write_provider(
        root,
        "none",
        ProviderSpec(
            dependencies=dict(BASE_DEPS),
            plugins=list(BASE_PLUGINS),
            privacy_manifest='{"scope": "none"}',
        ),
    )
    write_provider(
        root,
        "oidc",
        ProviderSpec(
            dependencies={**BASE_DEPS, **AUTH_DEPS},
            plugins=list(BASE_PLUGINS),
            privacy_manifest='{"scope": "auth"}',
        ),
    )
    write_provider(
        root,
        "workos",
        ProviderSpec(
            dependencies={**BASE_DEPS, **AUTH_DEPS},
            plugins=list(BASE_PLUGINS),
            privacy_manifest='{"scope": "auth"}',
        ),
    )
    write_provider(
        root,
        "clerk",
        ProviderSpec(
            dependencies={**BASE_DEPS, **AUTH_DEPS, **CLERK_EXTRA_DEPS},
            plugins=[BASE_PLUGINS[0], CLERK_PLUGIN, *BASE_PLUGINS[1:]],
            privacy_manifest='{"scope": "auth"}',
        ),
    )


class MobileNativeMatrixTests(unittest.TestCase):
    def setUp(self) -> None:
        self.module = load_module()

    def run_checker(self, *args: str, env: dict[str, str] | None = None):
        environment = {
            **os.environ,
            "PYTHONPATH": str(ROOT / "scripts"),
            **(env or {}),
        }
        return run_process(
            ["python3", str(SCRIPT), *args],
            env=environment,
            capture_output=True,
            text=True,
        )

    def test_valid_matrix_passes_and_records_step_count(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            write_valid_matrix(root)
            counts = root / "counts.txt"
            result = self.run_checker(
                "--fixtures-dir",
                str(root),
                env={"BAUKIT_GATE_COUNTS": str(counts)},
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(
                counts.read_text(encoding="utf-8").strip(),
                f"checked {EXPECTED_PROVIDER_COUNT} mobile native matrix providers",
            )

    def test_workos_adding_native_dependency_fails_loudly(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            write_valid_matrix(root)
            write_provider(
                root,
                "workos",
                ProviderSpec(
                    dependencies={**BASE_DEPS, **AUTH_DEPS, "react-native-workos-extra": "1.0.0"},
                    plugins=list(BASE_PLUGINS),
                    privacy_manifest='{"scope": "auth"}',
                ),
            )
            result = self.run_checker("--fixtures-dir", str(root))
            self.assertEqual(result.returncode, EXIT_FAILURE)
            self.assertIn("workos dependencies differ from oidc", result.stderr)
            self.assertIn("react-native-workos-extra", result.stderr)

    def test_workos_version_or_plugin_or_manifest_drift_fails_loudly(self) -> None:
        cases = (
            (
                "version",
                ProviderSpec(
                    dependencies={**BASE_DEPS, **AUTH_DEPS, "expo-sqlite": "99.0.0"},
                    plugins=list(BASE_PLUGINS),
                    privacy_manifest='{"scope": "auth"}',
                ),
                "version mismatch: expo-sqlite",
            ),
            (
                "plugin",
                ProviderSpec(
                    dependencies={**BASE_DEPS, **AUTH_DEPS},
                    plugins=[*BASE_PLUGINS, "['react-native-workos']"],
                    privacy_manifest='{"scope": "auth"}',
                ),
                "workos Expo plugins differ from oidc",
            ),
            (
                "autolinking",
                ProviderSpec(
                    dependencies={**BASE_DEPS, **AUTH_DEPS},
                    plugins=list(BASE_PLUGINS),
                    autolinking={"android": {"buildFromSource": ["expo-sqlite", "other"]}},
                    privacy_manifest='{"scope": "auth"}',
                ),
                "workos expo.autolinking differs from oidc",
            ),
            (
                "local-plugin-file",
                ProviderSpec(
                    dependencies={**BASE_DEPS, **AUTH_DEPS},
                    plugins=list(BASE_PLUGINS),
                    plugin_files={
                        "with-data-protection.cjs": "module.exports = () => ({ mutated: true });\n",
                        "with-qa-local-network.cjs": "module.exports = (c) => c;\n",
                    },
                    privacy_manifest='{"scope": "auth"}',
                ),
                "workos local plugin or module files differ from oidc",
            ),
            (
                "privacy-manifest",
                ProviderSpec(
                    dependencies={**BASE_DEPS, **AUTH_DEPS},
                    plugins=list(BASE_PLUGINS),
                    privacy_manifest='{"scope": "workos-only"}',
                ),
                "workos privacy-manifest.json differs from oidc",
            ),
        )
        for label, spec, expected_message in cases:
            with self.subTest(case=label), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                write_valid_matrix(root)
                write_provider(root, "workos", spec)
                result = self.run_checker("--fixtures-dir", str(root))
                self.assertEqual(result.returncode, EXIT_FAILURE, result.stdout + result.stderr)
                self.assertIn(expected_message, result.stderr)

    def test_module_that_only_the_smaller_product_has_fails_loudly(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            write_valid_matrix(root)
            write_provider(
                root,
                "none",
                ProviderSpec(
                    dependencies=dict(BASE_DEPS),
                    plugins=list(BASE_PLUGINS),
                    module_files={"custom/android/Custom.kt": "class Custom\n"},
                ),
            )
            result = self.run_checker("--fixtures-dir", str(root))
            self.assertEqual(result.returncode, EXIT_FAILURE)
            self.assertIn(
                "none has local plugin or module files missing from oidc: "
                "modules/custom/android/Custom.kt",
                result.stderr,
            )

    def test_build_output_of_a_module_does_not_count(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            write_valid_matrix(root)
            output = root / "none/fixture/mobile/modules/custom/android/build/Custom.class"
            output.parent.mkdir(parents=True)
            output.write_text("compiled\n", encoding="utf-8")
            result = self.run_checker("--fixtures-dir", str(root))
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_none_adding_auth_native_dependency_fails_loudly(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            write_valid_matrix(root)
            write_provider(
                root,
                "none",
                ProviderSpec(
                    dependencies={**BASE_DEPS, "expo-secure-store": "57.0.4"},
                    plugins=list(BASE_PLUGINS),
                    privacy_manifest='{"scope": "none"}',
                ),
            )
            result = self.run_checker("--fixtures-dir", str(root))
            self.assertEqual(result.returncode, EXIT_FAILURE)
            self.assertIn("none must have zero auth native modules", result.stderr)
            self.assertIn("expo-secure-store", result.stderr)

    def test_clerk_missing_oidc_dependency_or_plugin_fails_loudly(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            write_valid_matrix(root)
            clerk_deps = {**BASE_DEPS, **AUTH_DEPS, **CLERK_EXTRA_DEPS}
            clerk_deps.pop("expo-web-browser")
            write_provider(
                root,
                "clerk",
                ProviderSpec(
                    dependencies=clerk_deps,
                    plugins=[BASE_PLUGINS[0], CLERK_PLUGIN, *BASE_PLUGINS[1:]],
                    privacy_manifest='{"scope": "auth"}',
                ),
            )
            result = self.run_checker("--fixtures-dir", str(root))
            self.assertEqual(result.returncode, EXIT_FAILURE)
            self.assertIn("oidc has dependencies missing from clerk", result.stderr)
            self.assertIn("expo-web-browser", result.stderr)

        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            write_valid_matrix(root)
            write_provider(
                root,
                "clerk",
                ProviderSpec(
                    dependencies={**BASE_DEPS, **AUTH_DEPS, **CLERK_EXTRA_DEPS},
                    plugins=list(BASE_PLUGINS),
                    privacy_manifest='{"scope": "auth"}',
                ),
            )
            result = self.run_checker("--fixtures-dir", str(root))
            self.assertEqual(result.returncode, EXIT_FAILURE)
            self.assertIn("clerk must be a strict plugin superset of oidc", result.stderr)

    def test_extract_config_plugins_preserves_urls_and_strips_comments(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            config = Path(work) / "app.config.ts"
            config.write_text(
                """
export default () => ({
  plugins: [
    // line comment with [brackets] and 'quotes'
    /* block comment */
    ['example-plugin', { url: 'https://example.com/a//b' }],
  ],
});
""",
                encoding="utf-8",
            )
            self.assertEqual(
                self.module.extract_config_plugins(config),
                ("['example-plugin', { url: 'https://example.com/a//b' }]",),
            )

    def test_missing_plugins_array_raises_value_error(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            config = Path(work) / "app.config.ts"
            config.write_text("export default () => ({ name: 'app' });\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                self.module.extract_config_plugins(config)

    def test_missing_cli_binary_exits_with_usage_error(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            missing_cli = Path(work) / "does-not-exist"
            result = self.run_checker("--cli", str(missing_cli))
            self.assertEqual(result.returncode, EXIT_MISSING_CLI)
            self.assertIn("baukit CLI not found", result.stderr)

    def test_without_with_prebuild_flag_does_not_invoke_expo_even_when_installed(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            write_valid_matrix(root)
            sentinel = root / "expo-invoked"
            for provider in ("none", "oidc", "workos", "clerk"):
                expo = root / provider / "fixture/mobile/node_modules/.bin/expo"
                expo.parent.mkdir(parents=True)
                expo.write_text(f"#!/bin/sh\ntouch '{sentinel}'\nexit 99\n", encoding="utf-8")
                expo.chmod(0o755)
            result = self.run_checker("--fixtures-dir", str(root))
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertFalse(sentinel.exists(), "expo must not be invoked without --with-prebuild")

    def test_with_prebuild_checks_prebuilt_android_files_and_data_protection(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            write_valid_matrix(root)
            for provider in ("none", "oidc", "workos", "clerk"):
                mobile = root / provider / "fixture/mobile"
                expo = mobile / "node_modules/.bin/expo"
                expo.parent.mkdir(parents=True)
                manifest_body = (
                    "<manifest package='dev.baukit.fixture'/>\n"
                    if provider != "workos"
                    else "<manifest package='dev.baukit.fixture' extra='drift'/>\n"
                )
                expo.write_text(
                    "#!/bin/sh\n"
                    "mkdir -p android/app/src/main\n"
                    "printf 'rootProject.name = \"fixture\"\\n' > android/settings.gradle\n"
                    "printf 'buildscript {}\\n' > android/build.gradle\n"
                    "printf 'android {}\\n' > android/app/build.gradle\n"
                    f'printf "%s" "{manifest_body}" > android/app/src/main/AndroidManifest.xml\n',
                    encoding="utf-8",
                )
                expo.chmod(0o755)
                check_dp = mobile / "scripts/check-data-protection.mjs"
                check_dp.parent.mkdir(parents=True)
                check_dp.write_text("process.exit(0);\n", encoding="utf-8")
                expo_config = mobile / "node_modules/expo/config/index.js"
                expo_config.parent.mkdir(parents=True)
                plugins_json = json.dumps(
                    ["expo-build-properties", ["@clerk/expo", {"appleSignIn": False}]]
                    if provider == "clerk"
                    else ["expo-build-properties"]
                )
                expo_config_source = (
                    "module.exports = { getConfig: () => ({ exp: "
                    f"{{ plugins: {plugins_json} }} }}) }};\n"
                )
                expo_config.write_text(expo_config_source, encoding="utf-8")
            result = self.run_checker(
                "--fixtures-dir", str(root), "--with-prebuild", "--no-install"
            )
            self.assertEqual(result.returncode, EXIT_FAILURE)
            self.assertIn(
                "prebuilt android/app/src/main/AndroidManifest.xml differs between workos and oidc",
                result.stderr,
            )

            workos_expo = root / "workos/fixture/mobile/node_modules/.bin/expo"
            workos_expo.write_text(
                (root / "oidc/fixture/mobile/node_modules/.bin/expo").read_text(encoding="utf-8"),
                encoding="utf-8",
            )
            workos_expo.chmod(0o755)
            passing = self.run_checker(
                "--fixtures-dir", str(root), "--with-prebuild", "--no-install"
            )
            self.assertEqual(passing.returncode, 0, passing.stdout + passing.stderr)

    def test_real_baukit_cli_matrix_passes_under_five_seconds(self) -> None:
        cli = Path(os.environ.get("BAUKIT_CLI", str(ROOT / "cli/target/debug/baukit")))
        if not cli.is_file():
            self.skipTest(f"baukit CLI not built at {cli}")
        started = time.monotonic()
        result = self.run_checker("--cli", str(cli))
        elapsed = time.monotonic() - started
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("verified none, oidc, workos, clerk", result.stdout)
        self.assertLess(elapsed, MAX_END_TO_END_SECONDS)

    def test_default_cli_path_prefers_env_var(self) -> None:
        with mock.patch.dict(os.environ, {"BAUKIT_CLI": "/custom/baukit"}):
            self.assertEqual(self.module.default_cli_path(), Path("/custom/baukit"))


if __name__ == "__main__":
    unittest.main()
