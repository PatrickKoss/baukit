"""Promtool tests for the PrometheusRule that the baukit-app chart renders from its slo values.

Need promtool, pint and helm in .tools.
"""

from __future__ import annotations

import importlib.util
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
CHART = ROOT / "deploy/chart/baukit-app"
FIXTURE = Path(__file__).resolve().parent / "chart-slo"
CHECK_RULES = ROOT / "deploy/observability/lint/check-rules.sh"
CHECK_METRIC_NAMES = ROOT / "deploy/observability/lint/check-metric-names.py"
HELM = ROOT / ".tools/bin/helm"
RULE_TEMPLATE = "templates/prometheusrule.yaml"
PROMETHEUS_RULE_API = "monitoring.coreos.com/v1/PrometheusRule"


def load_process_runner():
    spec = importlib.util.spec_from_file_location(
        "process_runner", ROOT / "scripts/process_runner.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


PROCESS_RUNNER = load_process_runner()


def run(*command: str | Path) -> subprocess.CompletedProcess[str]:
    return PROCESS_RUNNER.run_process(
        [str(part) for part in command], capture_output=True, text=True, cwd=ROOT
    )


def render(*arguments: str) -> subprocess.CompletedProcess[str]:
    return run(
        HELM,
        "template",
        "slo",
        CHART,
        "-f",
        CHART / "tests/images-values.yaml",
        "--api-versions",
        PROMETHEUS_RULE_API,
        *arguments,
    )


def rule_file(manifest: str) -> str:
    """The spec of the rendered PrometheusRule as a Prometheus rule file."""
    lines = manifest.splitlines()
    start = lines.index("spec:") + 1
    return "\n".join(line.removeprefix("  ") for line in lines[start:]) + "\n"


class ChartSloRulesTest(unittest.TestCase):
    def rendered_pack(self) -> Path:
        result = render("-f", str(FIXTURE / "values.yaml"), "-s", RULE_TEMPLATE)
        self.assertEqual(result.returncode, 0, result.stderr)
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        pack = Path(directory.name) / "chart-slo"
        (pack / "alerts").mkdir(parents=True)
        (pack / "tests").mkdir()
        (pack / "alerts/slo.rules.yml").write_text(rule_file(result.stdout), encoding="utf-8")
        test = (FIXTURE / "slo.rules.test.yml").read_text(encoding="utf-8")
        (pack / "tests/slo.rules.test.yml").write_text(
            test.replace("  - slo.rules.yml", "  - ../alerts/slo.rules.yml"), encoding="utf-8"
        )
        return pack

    def test_rendered_rules_pass_promtool_tests_and_pint(self) -> None:
        pack = self.rendered_pack()
        result = run(CHECK_RULES, pack)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("SUCCESS", result.stdout + result.stderr)

    def test_rendered_rules_use_catalog_metrics_and_existing_runbooks(self) -> None:
        pack = self.rendered_pack()
        empty_root = pack / "empty-root"
        empty_root.mkdir()
        result = run(
            "python3",
            CHECK_METRIC_NAMES,
            "--observability-root",
            empty_root,
            "--rules",
            pack / "alerts/slo.rules.yml",
            "--runbooks",
            ROOT / "docs/runbooks/app",
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_a_wrong_objective_fails_the_promtool_tests(self) -> None:
        pack = self.rendered_pack()
        rules = pack / "alerts/slo.rules.yml"
        rules.write_text(
            rules.read_text(encoding="utf-8").replace("(1 - 0.9999)", "(1 - 0.999)"),
            encoding="utf-8",
        )
        result = run(CHECK_RULES, pack)
        self.assertNotEqual(result.returncode, 0)

    def test_without_slo_values_the_chart_renders_no_rule(self) -> None:
        result = render()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("kind: PrometheusRule", result.stdout)

    def test_slo_needs_a_runbook_base_url(self) -> None:
        result = render("--set", "slo.enabled=true")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("slo.runbookBaseUrl is required", result.stderr)

    def test_a_latency_target_must_be_a_bucket_bound(self) -> None:
        result = render(
            "--set",
            "slo.enabled=true",
            "--set",
            "slo.runbookBaseUrl=https://runbooks.example",
            "--set-string",
            "slo.latency.target=500ms",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("/slo/latency/target", result.stderr)
