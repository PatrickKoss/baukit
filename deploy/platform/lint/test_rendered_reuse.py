from __future__ import annotations

import importlib.util
import os
import stat
import tempfile
import tomllib
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
RUNNER_SPEC = importlib.util.spec_from_file_location(
    "process_runner", REPO_ROOT / "scripts/process_runner.py"
)
assert RUNNER_SPEC is not None and RUNNER_SPEC.loader is not None
process_runner = importlib.util.module_from_spec(RUNNER_SPEC)
RUNNER_SPEC.loader.exec_module(process_runner)

VALIDATE_SH = REPO_ROOT / "deploy/platform/validate.sh"
PLATFORM_IMAGES_SH = REPO_ROOT / "scripts/platform-images.sh"
KYVERNO_POLICIES_SH = REPO_ROOT / "scripts/kyverno-policies.sh"
CHECK_RULES_SH = REPO_ROOT / "deploy/observability/lint/check-rules.sh"
PINNED_TOOLS = tomllib.loads((REPO_ROOT / "deploy/tools.toml").read_text(encoding="utf-8"))["tools"]


def make_stub_tools(root: Path, scripts: dict[str, str]) -> Path:
    bin_dir = root / "bin"
    markers = root / "markers"
    bin_dir.mkdir(parents=True, exist_ok=True)
    markers.mkdir(parents=True, exist_ok=True)
    for name, body in scripts.items():
        binary = bin_dir / name
        binary.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        binary.chmod(binary.stat().st_mode | stat.S_IXUSR)
        if name in PINNED_TOOLS:
            (markers / name).write_text(PINNED_TOOLS[name]["version"], encoding="utf-8")
    return root


def clean_env(**extra: str) -> dict[str, str]:
    env = {
        key: value
        for key, value in os.environ.items()
        if key not in {"BAUKIT_PLATFORM_RENDERED_DIR", "BAUKIT_TOOLS_DIR", "BAUKIT_GATE_COUNTS"}
    }
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    env.update(extra)
    return env


VALIDATE_TOOLS = ("kustomize", "kubeconform", "helm", "flux", "kyverno")


class RenderedReuseTests(unittest.TestCase):
    def test_validate_rejects_missing_or_empty_rendered_dir(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            tools_dir = make_stub_tools(
                tmp_path / "tools",
                {tool: "exit 0" for tool in VALIDATE_TOOLS},
            )
            empty = tmp_path / "empty"
            empty.mkdir()
            missing = tmp_path / "missing"
            for args, extra in (
                (["--rendered", str(missing)], {}),
                (["--rendered", str(empty)], {}),
                ([], {"BAUKIT_PLATFORM_RENDERED_DIR": str(empty)}),
            ):
                result = process_runner.run_process(
                    ["bash", str(VALIDATE_SH), *args],
                    env=clean_env(BAUKIT_TOOLS_DIR=str(tools_dir), **extra),
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn("rendered platform directory is missing or empty", result.stderr)

    def test_validate_rejects_mutually_exclusive_render_flags(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            tools_dir = make_stub_tools(
                tmp_path / "tools",
                {tool: "exit 0" for tool in VALIDATE_TOOLS},
            )
            rendered = tmp_path / "rendered"
            rendered.mkdir()
            (rendered / "base.yaml").write_text("kind: Namespace\n", encoding="utf-8")
            result = process_runner.run_process(
                [
                    "bash",
                    str(VALIDATE_SH),
                    "--render-to",
                    str(tmp_path / "out"),
                    "--rendered",
                    str(rendered),
                ],
                env=clean_env(BAUKIT_TOOLS_DIR=str(tools_dir)),
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 2, result.stderr)
            self.assertIn("cannot be combined", result.stderr)

    def test_platform_images_rejects_missing_or_empty_rendered_dir(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            empty = Path(tmp) / "empty"
            empty.mkdir()
            missing = Path(tmp) / "missing"
            for args, extra in (
                (["--rendered", str(missing)], {}),
                (["--rendered", str(empty)], {}),
                ([], {"BAUKIT_PLATFORM_RENDERED_DIR": str(empty)}),
            ):
                result = process_runner.run_process(
                    ["bash", str(PLATFORM_IMAGES_SH), *args],
                    env=clean_env(**extra),
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn("rendered platform directory is missing or empty", result.stderr)

    def test_platform_images_reuses_rendered_dir_without_kustomize_or_rerender(self) -> None:
        sentinel_image = f"example.invalid/b3-reuse-check:1.0@sha256:{'a' * 64}"
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            rendered = tmp_path / "rendered"
            rendered.mkdir()
            (rendered / "only.yaml").write_text(
                "apiVersion: apps/v1\n"
                "kind: Deployment\n"
                "metadata:\n"
                "  name: stub\n"
                "spec:\n"
                "  template:\n"
                "    spec:\n"
                "      containers:\n"
                "        - name: app\n"
                f"          image: {sentinel_image}\n",
                encoding="utf-8",
            )
            trivy_calls = tmp_path / "trivy-calls.log"
            tools_dir = make_stub_tools(
                tmp_path / "tools",
                {
                    "trivy": (
                        f'printf "%s\\n" "$*" >> "{trivy_calls}"\n'
                        'case "$*" in\n'
                        "  *--download-*) exit 0 ;;\n"
                        "  *--format*) printf '{\"Results\":[]}\\n' ;;\n"
                        "esac\n"
                        "exit 0"
                    ),
                },
            )
            for args, extra in (
                (["--rendered", str(rendered)], {}),
                ([], {"BAUKIT_PLATFORM_RENDERED_DIR": str(rendered)}),
            ):
                trivy_calls.unlink(missing_ok=True)
                result = process_runner.run_process(
                    ["bash", str(PLATFORM_IMAGES_SH), *args],
                    env=clean_env(
                        BAUKIT_TOOLS_DIR=str(tools_dir),
                        BAUKIT_TRIVY_CACHE=str(tmp_path / "trivy-cache"),
                        **extra,
                    ),
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertNotEqual(result.returncode, 2, result.stderr)
                self.assertTrue(trivy_calls.is_file())
                log = trivy_calls.read_text(encoding="utf-8")
                self.assertIn("--download-db-only", log)
                self.assertIn(sentinel_image, log)

    def test_kyverno_policies_rejects_missing_or_empty_rendered_dir(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            empty = tmp_path / "empty"
            empty.mkdir()
            missing = tmp_path / "missing"
            tools_dir = make_stub_tools(
                tmp_path / "tools",
                {"helm": "exit 0", "kyverno": "exit 0"},
            )
            for args, extra in (
                (["apply", "--rendered", str(missing)], {}),
                (["apply", "--rendered", str(empty)], {}),
                (["apply"], {"BAUKIT_PLATFORM_RENDERED_DIR": str(empty)}),
            ):
                result = process_runner.run_process(
                    ["sh", str(KYVERNO_POLICIES_SH), *args],
                    env=clean_env(BAUKIT_TOOLS_DIR=str(tools_dir), **extra),
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn("rendered platform directory is missing or empty", result.stderr)


class ParallelCheckRulesTests(unittest.TestCase):
    def make_pack(self, root: Path, name: str, tests: list[str]) -> Path:
        pack = root / name
        (pack / "alerts").mkdir(parents=True)
        (pack / "alerts" / "rules.yml").write_text("groups: []\n", encoding="utf-8")
        (pack / "tests").mkdir(parents=True)
        for test_name in tests:
            (pack / "tests" / test_name).write_text(
                "rule_files:\n  - ../alerts/rules.yml\n",
                encoding="utf-8",
            )
        return pack

    def test_parallel_check_rules_preserves_order_and_counts(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            pack_a = self.make_pack(tmp_path, "pack-a", ["a1.test.yml", "a2.test.yml"])
            pack_b = self.make_pack(tmp_path, "pack-b", ["b1.test.yml"])
            counts = tmp_path / "counts.txt"
            tools_dir = make_stub_tools(
                tmp_path / "tools",
                {
                    "promtool": 'printf "promtool %s\\n" "$*"',
                    "pint": 'printf "pint %s\\n" "$*"',
                },
            )
            result = process_runner.run_process(
                ["bash", str(CHECK_RULES_SH), str(pack_a), str(pack_b)],
                env=clean_env(
                    BAUKIT_TOOLS_DIR=str(tools_dir),
                    BAUKIT_GATE_COUNTS=str(counts),
                    BAUKIT_GATE_WORKERS="4",
                ),
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(
                counts.read_text(encoding="utf-8").splitlines(),
                [
                    "checked 1 rule files",
                    "checked 2 rule tests",
                    "checked 1 rule files",
                    "checked 1 rule tests",
                ],
            )
            lines = result.stdout.splitlines()
            self.assertLess(
                lines.index(f"promtool check rules {pack_a / 'alerts' / 'rules.yml'}"),
                lines.index(f"promtool check rules {pack_b / 'alerts' / 'rules.yml'}"),
            )
            self.assertIn(f"promtool test rules {pack_a / 'tests' / 'a1.test.yml'}", lines)
            self.assertIn(f"promtool test rules {pack_a / 'tests' / 'a2.test.yml'}", lines)
            self.assertIn(f"promtool test rules {pack_b / 'tests' / 'b1.test.yml'}", lines)

    def test_parallel_check_rules_propagates_failure(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            pack_a = self.make_pack(tmp_path, "pack-a", ["ok.test.yml", "bad.test.yml"])
            tools_dir = make_stub_tools(
                tmp_path / "tools",
                {
                    "promtool": (
                        'case "$*" in *bad.test.yml*) echo "boom" >&2; exit 1 ;; esac\necho "ok"'
                    ),
                    "pint": 'echo "ok"',
                },
            )
            result = process_runner.run_process(
                ["bash", str(CHECK_RULES_SH), str(pack_a)],
                env=clean_env(BAUKIT_TOOLS_DIR=str(tools_dir), BAUKIT_GATE_WORKERS="2"),
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("boom", result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
