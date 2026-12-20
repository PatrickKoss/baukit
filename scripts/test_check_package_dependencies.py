from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from process_runner import run_process

SPEC = importlib.util.spec_from_file_location(
    "check_package_dependencies", Path(__file__).with_name("check-package-dependencies.py")
)
assert SPEC is not None and SPEC.loader is not None
check = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check)


class PackedDependenciesTest(unittest.TestCase):
    def test_local_specifiers_are_rejected_in_every_published_group(self) -> None:
        for group in check.DEPENDENCY_GROUPS:
            for protocol in check.LOCAL_PROTOCOLS:
                with (
                    self.subTest(group=group, protocol=protocol),
                    tempfile.TemporaryDirectory() as temporary,
                ):
                    directory = Path(temporary)
                    (directory / "package.json").write_text(
                        json.dumps(
                            {
                                "name": "@baukit/pack-test",
                                "version": "1.0.0",
                                group: {"@baukit/sibling": protocol + "*"},
                            }
                        )
                    )
                    with self.assertRaisesRegex(ValueError, f"{group}.*{protocol}"):
                        check.check_package(directory)

    def test_pack_output_of_npm_11_and_npm_12_is_read(self) -> None:
        entry = {"name": "@baukit/pack-test", "filename": "baukit-pack-test-1.0.0.tgz"}
        for output in ([entry], {"@baukit/pack-test": entry}):
            with self.subTest(shape=type(output).__name__):
                self.assertEqual(
                    check.packed_filename(json.dumps(output), Path(".")),
                    "baukit-pack-test-1.0.0.tgz",
                )
        with self.assertRaisesRegex(ValueError, "expected one npm archive"):
            check.packed_filename(json.dumps([entry, entry]), Path("."))

    def test_registry_ranges_and_local_dev_dependencies_are_accepted(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            (directory / "package.json").write_text(
                json.dumps(
                    {
                        "name": "@baukit/pack-test",
                        "version": "1.0.0",
                        **{
                            group: {"@baukit/sibling": "^1.0.0"}
                            for group in check.DEPENDENCY_GROUPS
                        },
                        "devDependencies": {"@baukit/sibling": "workspace:*"},
                    }
                )
            )
            result = run_process(
                [sys.executable, str(Path(check.__file__)), str(directory)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("Checked npm dependency specifiers in 1 packed packages", result.stdout)

    def test_without_arguments_every_workspace_package_is_packed(self) -> None:
        # The package-dependencies gate step runs this command on the real workspace.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for directory, dependencies in (
                ("a", {"@baukit/pack-b": "^1.0.0"}),
                ("b", {"@baukit/pack-a": "workspace:*"}),
            ):
                package = root / "typescript/packages" / directory
                package.mkdir(parents=True)
                (package / "package.json").write_text(
                    json.dumps(
                        {
                            "name": f"@baukit/pack-{directory}",
                            "version": "1.0.0",
                            "dependencies": dependencies,
                        }
                    )
                )
            stdout = io.StringIO()
            with (
                mock.patch.object(check, "ROOT", root),
                mock.patch.object(sys, "argv", ["check-package-dependencies.py"]),
                contextlib.redirect_stderr(io.StringIO()) as stderr,
                contextlib.redirect_stdout(stdout),
                self.assertRaises(SystemExit) as failed,
            ):
                check.main()
            self.assertEqual(failed.exception.code, 1)
            self.assertIn("@baukit/pack-b dependencies: @baukit/pack-a", stderr.getvalue())
            (root / "typescript/packages/b/package.json").write_text(
                json.dumps({"name": "@baukit/pack-b", "version": "1.0.0"})
            )
            with (
                mock.patch.object(check, "ROOT", root),
                mock.patch.object(sys, "argv", ["check-package-dependencies.py"]),
                contextlib.redirect_stdout(stdout),
            ):
                check.main()
            self.assertIn(
                "Checked npm dependency specifiers in 2 packed packages", stdout.getvalue()
            )

    def test_command_fails_for_a_workspace_dependency(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            (directory / "package.json").write_text(
                json.dumps(
                    {
                        "name": "@baukit/pack-test",
                        "version": "1.0.0",
                        "dependencies": {"@baukit/sibling": "workspace:*"},
                    }
                )
            )
            result = run_process(
                [sys.executable, str(Path(check.__file__)), str(directory)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("dependencies: @baukit/sibling requires workspace:*", result.stderr)

    def test_suite_client_installs_with_its_peers_from_npm_archives(self) -> None:
        manifests = check.typescript_manifests(check.ROOT)
        names = ("@baukit/integrations-client", "@baukit/localization-core", "@baukit/suite-client")
        packed_manifests = {name: manifests[name] for name in names}
        pending = list(packed_manifests.values())
        while pending:
            manifest = pending.pop()
            for name in json.loads(manifest.read_text()).get("dependencies", {}):
                if name in packed_manifests:
                    continue
                candidates = (
                    parent / "node_modules" / name / "package.json"
                    for parent in (manifest.parent, *manifest.parent.parents)
                )
                dependency = next((path.resolve() for path in candidates if path.is_file()), None)
                self.assertIsNotNone(dependency, f"install {name} before running package checks")
                packed_manifests[name] = dependency
                pending.append(dependency)
        with tempfile.TemporaryDirectory() as temporary:
            consumer = Path(temporary)
            archives = []
            # Include installed runtime dependencies without relying on npm's registry cache.
            for manifest in packed_manifests.values():
                packed = run_process(
                    ["npm", "pack", "--json", "--ignore-scripts", "--pack-destination", temporary],
                    cwd=manifest.parent,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(packed.returncode, 0, packed.stdout + packed.stderr)
                archives.append(str(consumer / check.packed_filename(packed.stdout, consumer)))
            (consumer / "package.json").write_text(
                json.dumps(
                    {
                        "name": "suite-client-consumer",
                        "version": "0.0.0",
                        "private": True,
                    }
                )
            )
            installed = run_process(
                [
                    "npm",
                    "install",
                    "--offline",
                    "--ignore-scripts",
                    "--no-audit",
                    "--no-fund",
                    *archives,
                ],
                cwd=consumer,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(installed.returncode, 0, installed.stdout + installed.stderr)
            for name, manifest in packed_manifests.items():
                package = json.loads(
                    (consumer / "node_modules" / name / "package.json").read_text()
                )
                self.assertEqual(package["name"], name)
                self.assertEqual(package["version"], json.loads(manifest.read_text())["version"])
            verified = run_process(
                [
                    "node",
                    "--input-type=module",
                    "-e",
                    """
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { verifyTicket } from '@baukit/suite-client/entitlements';
const fixture = JSON.parse(readFileSync(process.argv[1], 'utf8'));
const vector = fixture.vectors[0];
assert.equal(vector.expected, 'ok');
assert.deepEqual(verifyTicket(vector.ticket, fixture.jwks, {
  issuer: fixture.issuer, audience: vector.audience, now: vector.now,
}), vector.claims);
const cjs = createRequire(import.meta.url)('@baukit/suite-client/entitlements');
assert.deepEqual(cjs.verifyTicket(vector.ticket, fixture.jwks, {
  issuer: fixture.issuer, audience: vector.audience, now: vector.now,
}), vector.claims);
""",
                    str(check.ROOT / "fixtures/entitlement-tickets/v1/vectors.json"),
                ],
                cwd=consumer,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(verified.returncode, 0, verified.stdout + verified.stderr)

    def test_worker_count_honors_gate_workers_and_bounds(self) -> None:
        with mock.patch.dict(os.environ, {"BAUKIT_GATE_WORKERS": "3"}):
            self.assertEqual(check.worker_count(10), 3)
            self.assertEqual(check.worker_count(2), 2)
        with mock.patch.dict(os.environ, {"BAUKIT_GATE_WORKERS": "invalid"}):
            self.assertGreaterEqual(check.worker_count(10), 1)
        self.assertEqual(check.worker_count(10, requested=4), 4)
        self.assertEqual(check.worker_count(1, requested=4), 1)

    def test_packed_exports_args_extracts_flags_from_test_script(self) -> None:
        self.assertIsNone(check.packed_exports_args({}))
        self.assertIsNone(check.packed_exports_args({"scripts": {"test": "vitest run"}}))
        self.assertEqual(
            check.packed_exports_args(
                {"scripts": {"test": "vitest run && node ../../scripts/test-packed-exports.mjs"}}
            ),
            (),
        )
        self.assertEqual(
            check.packed_exports_args(
                {
                    "scripts": {
                        "test": (
                            "vitest run && node ../../scripts/test-packed-exports.mjs "
                            "--load ./peers --load ./entitlements && echo done"
                        )
                    }
                }
            ),
            ("--load", "./peers", "--load", "./entitlements"),
        )

    def test_parallel_pack_verifies_shared_packed_exports_and_reports_failures(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            pkg_a = root / "packages/a"
            pkg_b = root / "packages/b"
            pkg_a.mkdir(parents=True)
            pkg_b.mkdir(parents=True)
            (pkg_a / "index.js").write_text("export const answer = 42;\n", encoding="utf-8")
            (pkg_a / "package.json").write_text(
                json.dumps(
                    {
                        "name": "@baukit/pack-a",
                        "version": "1.0.0",
                        "type": "module",
                        "exports": {".": "./index.js"},
                        "files": ["index.js"],
                        "scripts": {"test": "node ../../scripts/test-packed-exports.mjs"},
                    }
                ),
                encoding="utf-8",
            )
            (pkg_b / "index.js").write_text(
                "import { answer } from '@baukit/pack-a';\nexport const doubled = answer * 2;\n",
                encoding="utf-8",
            )
            (pkg_b / "package.json").write_text(
                json.dumps(
                    {
                        "name": "@baukit/pack-b",
                        "version": "1.0.0",
                        "type": "module",
                        "dependencies": {"@baukit/pack-a": "^1.0.0"},
                        "exports": {".": "./index.js"},
                        "files": ["index.js"],
                        "scripts": {"test": "node ../../scripts/test-packed-exports.mjs --load ."},
                    }
                ),
                encoding="utf-8",
            )

            checked_packages, checked_exports = check.check_packages(
                [pkg_a, pkg_b], verify_exports=True, max_workers=2
            )
            self.assertEqual((checked_packages, checked_exports), (2, 2))

            (pkg_b / "package.json").write_text(
                json.dumps(
                    {
                        "name": "@baukit/pack-b",
                        "version": "1.0.0",
                        "type": "module",
                        "exports": {".": "./missing.js"},
                        "files": ["index.js"],
                        "scripts": {"test": "node ../../scripts/test-packed-exports.mjs"},
                    }
                ),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, "@baukit/pack-b: packed exports check failed"):
                check.check_packages([pkg_a, pkg_b], verify_exports=True, max_workers=2)

    def test_parallel_pack_reports_all_invalid_packages_in_order(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            dirs = []
            for label in ("first", "second"):
                package = root / label
                package.mkdir()
                (package / "package.json").write_text(
                    json.dumps(
                        {
                            "name": f"@baukit/{label}",
                            "version": "1.0.0",
                            "dependencies": {"@baukit/dep": "workspace:*"},
                        }
                    ),
                    encoding="utf-8",
                )
                dirs.append(package)
            with self.assertRaises(ValueError) as raised:
                check.check_packages(dirs, verify_exports=False, max_workers=2)
            message = str(raised.exception)
            self.assertIn("@baukit/first", message)
            self.assertIn("@baukit/second", message)
            self.assertLess(message.index("@baukit/first"), message.index("@baukit/second"))

    def test_publish_packages_skips_packed_export_runtime_loading(self) -> None:
        script = (check.ROOT / "scripts/publish-packages.sh").read_text(encoding="utf-8")
        self.assertIn('check-package-dependencies.py --skip-exports "$dir"', script)
