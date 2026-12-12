"""Evaluates the rendered Flagger MetricTemplate queries with promtool.

Flagger halts a canary when a query returns no sample and rolls it back after
`canary.analysis.threshold` failed checks, so each test asserts the value a check sees.

Need promtool and helm in .tools.
"""

from __future__ import annotations

import json
import re
import tempfile
import unittest
from pathlib import Path

import yaml
from test_chart_slo import CHART, HELM, ROOT, run

PROMTOOL = ROOT / ".tools/bin/promtool"
PLATFORM_TEMPLATES = ROOT / "deploy/platform/flagger/metric-templates.yaml"
SERVICE_MONITOR_API = "monitoring.coreos.com/v1/ServiceMonitor"
WINDOW = "2m"
VARIABLES = {"product": "shop", "environment": "testing", "objective": "0.999"}
CANARY_VALUES = (
    "canary.enabled=true",
    "route.enabled=true",
    "serviceMonitor.enabled=true",
    f"product={VARIABLES['product']}",
    f"deploymentEnvironment={VARIABLES['environment']}",
)
CHART_PREFIX = "shop-baukit-app-api-"
EVALUATED_AT = "10m"
IDLE = "7x20"
ROUNDED_TO = 0.125
PLACEHOLDER = re.compile(r"\{\{\s*(?:variables\.)?(\w+)\s*\}\}")


def queries(manifest: str) -> dict[str, str]:
    """The query Flagger sends for each MetricTemplate, by template name."""
    values = {**VARIABLES, "interval": WINDOW}
    return {
        doc["metadata"]["name"]: PLACEHOLDER.sub(
            lambda match: values[match[1]], doc["spec"]["query"]
        )
        for doc in yaml.safe_load_all(manifest)
        if doc and doc["kind"] == "MetricTemplate"
    }


def chart_queries() -> dict[str, str]:
    settings = [part for value in CANARY_VALUES for part in ("--set", value)]
    result = run(
        HELM,
        "template",
        "shop",
        CHART,
        "-f",
        CHART / "tests/images-values.yaml",
        "--api-versions",
        SERVICE_MONITOR_API,
        *settings,
    )
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    return queries(result.stdout)


def http(status: str, values: str, rollout: str = "canary") -> tuple[str, str]:
    labels = (
        'product="shop", service="shop-api", environment="testing", '
        f'rollout="{rollout}", status="{status}"'
    )
    return f"http_requests_total{{{labels}}}", values


def worker(metric: str, values: str, **labels: str) -> tuple[str, str]:
    identity = {"product": "shop", "service": "shop-worker", "environment": "testing", **labels}
    rendered = ", ".join(f'{key}="{value}"' for key, value in identity.items())
    return f"{metric}{{{rendered}}}", values


class QueryTest(unittest.TestCase):
    def assert_value(
        self, query: str, series: list[tuple[str, str]], expected: float | None
    ) -> None:
        samples = [] if expected is None else [{"labels": "{}", "value": expected}]
        document = {
            "evaluation_interval": "30s",
            "tests": [
                {
                    "interval": "30s",
                    "input_series": [{"series": name, "values": values} for name, values in series],
                    "promql_expr_test": [
                        {
                            "expr": f"round(({query}), {ROUNDED_TO})",
                            "eval_time": EVALUATED_AT,
                            "exp_samples": samples,
                        }
                    ],
                }
            ],
        }
        with tempfile.TemporaryDirectory() as directory:
            test = Path(directory) / "query.test.yml"
            test.write_text(json.dumps(document), encoding="utf-8")
            result = run(PROMTOOL, "test", "rules", test)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


class HttpGateTest(QueryTest):
    """The chart's templates and the shared ones in flagger-system answer alike."""

    @classmethod
    def setUpClass(cls) -> None:
        chart = chart_queries()
        platform = queries(PLATFORM_TEMPLATES.read_text(encoding="utf-8"))
        cls.percent = {
            "chart": chart[f"{CHART_PREFIX}error-percent"],
            "platform": platform["baukit-http-error-percent"],
        }
        cls.burn = {
            "chart": chart[f"{CHART_PREFIX}error-budget-burn"],
            "platform": platform["baukit-http-error-budget-burn"],
        }

    def assert_gates(
        self, series: list[tuple[str, str]], percent: float | None, burn: float | None
    ) -> None:
        for source in ("chart", "platform"):
            with self.subTest(source=source, gate="error-percent"):
                self.assert_value(self.percent[source], series, percent)
            with self.subTest(source=source, gate="error-budget-burn"):
                self.assert_value(self.burn[source], series, burn)

    def test_traffic_without_any_5xx_series_is_zero(self) -> None:
        self.assert_gates([http("200", "0+30x20"), http("404", "0+3x20")], 0, 0)

    def test_5xx_responses_are_the_share_of_all_responses(self) -> None:
        self.assert_gates([http("200", "0+27x20"), http("503", "0+3x20")], 10, 100)

    def test_only_5xx_responses_fail_every_request(self) -> None:
        self.assert_gates([http("500", "0+30x20")], 100, 1000)

    def test_an_idle_canary_has_no_sample(self) -> None:
        self.assert_gates([http("200", IDLE), http("500", IDLE)], None, None)

    def test_a_canary_without_series_has_no_sample(self) -> None:
        self.assert_gates([http("200", "0+30x20", rollout="primary")], None, None)


class WorkerTemplateTest(QueryTest):
    @classmethod
    def setUpClass(cls) -> None:
        cls.queries = queries(PLATFORM_TEMPLATES.read_text(encoding="utf-8"))

    def test_an_idle_worker_with_existing_series_is_zero(self) -> None:
        idle = {
            "baukit-worker-failure-percent": [
                worker("worker_job_runs_total", IDLE, outcome="success"),
                worker("worker_job_runs_total", IDLE, outcome="failure"),
            ],
            "baukit-worker-p95-seconds": [
                worker("worker_job_duration_seconds_bucket", IDLE, le="1"),
                worker("worker_job_duration_seconds_bucket", IDLE, le="+Inf"),
            ],
            "baukit-worker-retry-rate": [worker("worker_job_runs_total", IDLE, outcome="retry")],
            "baukit-worker-queue-age": [worker("worker_queue_oldest_age_seconds", "0x20")],
        }
        self.assertEqual(
            set(idle), {name for name in self.queries if name.startswith("baukit-worker-")}
        )
        for name, series in idle.items():
            with self.subTest(template=name):
                self.assert_value(self.queries[name], series, 0)

    def test_a_worker_that_never_ran_a_job_is_zero(self) -> None:
        for name, query in self.queries.items():
            if name.startswith("baukit-worker-"):
                with self.subTest(template=name):
                    self.assert_value(query, [], 0)

    def test_a_busy_worker_reports_its_values(self) -> None:
        runs = [
            worker("worker_job_runs_total", "0+120x20", outcome="success"),
            worker("worker_job_runs_total", "0+15x20", outcome="failure"),
            worker("worker_job_runs_total", "0+15x20", outcome="retry"),
        ]
        durations = [
            worker("worker_job_duration_seconds_bucket", "0+9x20", le="1"),
            worker("worker_job_duration_seconds_bucket", "0+10x20", le="2"),
            worker("worker_job_duration_seconds_bucket", "0+10x20", le="+Inf"),
        ]
        cases = {
            "baukit-worker-failure-percent": (runs, 10),
            "baukit-worker-p95-seconds": (durations, 1.5),
            "baukit-worker-retry-rate": (runs, 0.5),
            "baukit-worker-queue-age": (
                [worker("worker_queue_oldest_age_seconds", "42x20")],
                42,
            ),
        }
        for name, (series, expected) in cases.items():
            with self.subTest(template=name):
                self.assert_value(self.queries[name], series, expected)


if __name__ == "__main__":
    unittest.main()
