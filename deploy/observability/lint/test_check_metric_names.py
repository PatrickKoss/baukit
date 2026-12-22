from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path

LINTER_PATH = Path(__file__).resolve().parent / "check-metric-names.py"
REFERENCE_VECTORS = (
    Path(__file__).resolve().parents[3] / "fixtures/observability/metric-references.json"
)
SPEC = importlib.util.spec_from_file_location("check_metric_names", LINTER_PATH)
assert SPEC is not None and SPEC.loader is not None
linter = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(linter)


def run(*arguments: str) -> tuple[int, str, str]:
    stdout = io.StringIO()
    stderr = io.StringIO()
    with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
        status = linter.main(arguments)
    return status, stdout.getvalue(), stderr.getvalue()


def dashboard(*expressions: str) -> str:
    panels = [{"targets": [{"expr": expression}]} for expression in expressions]
    return json.dumps({"panels": panels})


class ProductObservability:
    def __init__(self, root: Path) -> None:
        self.root = root / "observability"
        (self.root / "dashboards").mkdir(parents=True)
        (self.root / "alerts").mkdir()
        self.allowlist = root / "product-metrics.txt"
        self.runbooks = root / "runbooks"
        self.runbooks.mkdir()
        (self.runbooks / "product-stalled.md").write_text("# ProductStalled\n", encoding="utf-8")

    def write_dashboard(self, *expressions: str) -> None:
        (self.root / "dashboards" / "product.json").write_text(
            dashboard(*expressions), encoding="utf-8"
        )

    def write_alert(
        self,
        expression: str,
        runbook: str | None = "RUNBOOK_BASE_URL/product-stalled",
        directory: str = "alerts",
    ) -> None:
        annotations = (
            "" if runbook is None else f"        annotations:\n          runbook_url: {runbook}\n"
        )
        (self.root / directory).mkdir(exist_ok=True)
        (self.root / directory / "product.rules.yml").write_text(
            "groups:\n"
            "  - name: product\n"
            "    rules:\n"
            "      - record: product:orders:rate5m\n"
            "        expr: up\n"
            "      - alert: ProductStalled\n"
            f"        expr: {expression}\n{annotations}",
            encoding="utf-8",
        )

    def write_allowlist(self, content: str) -> None:
        self.allowlist.write_text(content, encoding="utf-8")

    def lint(self, *extra: str) -> tuple[int, str, str]:
        return run(
            "--observability-root",
            str(self.root),
            "--allowlist",
            str(self.allowlist),
            "--runbooks",
            str(self.runbooks),
            "--require-used",
            *extra,
        )


class BaukitInvocationTests(unittest.TestCase):
    def test_default_invocation_lints_baukit_observability(self) -> None:
        status, stdout, stderr = run()

        self.assertEqual(status, 0, stderr)
        self.assertRegex(
            stdout,
            r"^Observability metric-name lint passed: 1 dashboard\(s\), "
            r"\d+ rule file\(s\), \d+ local recording rule\(s\)\.\n$",
        )

    def test_platform_pack_alerts_resolve_to_platform_runbooks(self) -> None:
        platform = linter.ROOT / "deploy" / "observability-platform"
        status, _, stderr = run(
            "--observability-root",
            str(platform),
            "--allowlist",
            str(platform / "metrics.txt"),
            "--no-catalog",
            "--runbooks",
            str(linter.ROOT / "docs" / "runbooks" / "platform"),
            "--require-used",
        )

        self.assertEqual(status, 0, stderr)

    def test_every_baukit_alert_names_a_runbook_file(self) -> None:
        for root, runbooks in linter.BAUKIT_RUNBOOKS.items():
            paths = linter.rule_paths(
                root, (), linter.RULE_DIRECTORIES + linter.RUNBOOK_ONLY_DIRECTORIES
            )
            alerts = [
                alert
                for path in paths
                for alert in linter.alert_runbooks(path.read_text(encoding="utf-8"))
            ]
            with self.subTest(root=root.name):
                self.assertTrue(alerts)
                for _, name, url in alerts:
                    self.assertIsNone(
                        linter.runbook_problem(url, runbooks, linter.ROOT), (name, url)
                    )


class HistogramBucketTests(unittest.TestCase):
    def setUp(self) -> None:
        self.source = linter.BUCKET_TABLE_FILE.read_text(encoding="utf-8")

    def problems(self, source: str) -> list[str]:
        problems: list[str] = []
        linter.lint_histogram_buckets(source, problems)
        return problems

    def test_every_catalog_histogram_has_buckets(self) -> None:
        self.assertEqual(self.problems(self.source), [])

    def test_rejects_a_catalog_histogram_without_buckets(self) -> None:
        source = self.source.replace('("mcp_tool_duration_seconds", HTTP_DURATION_BUCKETS),', "")
        (problem,) = self.problems(source)
        self.assertIn("catalog histogram 'mcp_tool_duration_seconds' has no buckets", problem)

    def test_rejects_buckets_of_a_metric_outside_the_catalog(self) -> None:
        source = self.source.replace('"mcp_tool_duration_seconds"', '"mcp_tool_seconds"')
        self.assertEqual(len(self.problems(source)), 2)


class MetricReferenceVectorTests(unittest.TestCase):
    def test_shared_vectors(self) -> None:
        vectors = json.loads(REFERENCE_VECTORS.read_text(encoding="utf-8"))["vectors"]
        self.assertTrue(vectors)
        for vector in vectors:
            with self.subTest(vector["name"]):
                self.assertEqual(
                    sorted(linter.metric_references(vector["expression"])),
                    vector["references"],
                )


class ProductInvocationTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.product = ProductObservability(Path(directory.name))

    def test_accepts_product_metrics_and_histogram_series(self) -> None:
        self.product.write_allowlist(
            "# product metrics\n"
            "shop_orders_total\n"
            "shop_checkout_duration_seconds histogram  # latency\n"
        )
        self.product.write_dashboard(
            "sum(rate(shop_orders_total[5m]))",
            "histogram_quantile(0.95, sum by (le) "
            "(rate(shop_checkout_duration_seconds_bucket[5m])))",
            "sum(rate(http_requests_total[5m]))",
        )
        self.product.write_alert("rate(shop_orders_total[10m]) == 0")

        status, stdout, stderr = self.product.lint()

        self.assertEqual(status, 0, stderr)
        self.assertIn("1 dashboard(s), 1 rule file(s)", stdout)

    def test_rejects_metrics_missing_from_the_allowlist(self) -> None:
        self.product.write_allowlist("shop_orders_total\n")
        self.product.write_dashboard("sum(rate(shop_refunds_total[5m]))")

        status, _, stderr = self.product.lint()

        self.assertEqual(status, 1)
        self.assertIn("unknown metric 'shop_refunds_total'", stderr)

    def test_histogram_series_need_the_histogram_marker(self) -> None:
        self.product.write_allowlist("shop_checkout_duration_seconds\n")
        self.product.write_dashboard("rate(shop_checkout_duration_seconds_bucket[5m])")

        status, _, stderr = self.product.lint()

        self.assertEqual(status, 1)
        self.assertIn("unknown metric 'shop_checkout_duration_seconds_bucket'", stderr)

    def test_lints_extra_rule_files_outside_the_root(self) -> None:
        self.product.write_allowlist("shop_orders_total\n")
        extra_rules = self.product.allowlist.parent / "alerts.yml"
        extra_rules.write_text(
            "groups:\n"
            "  - name: extra\n"
            "    rules:\n"
            "      - alert: Unknown\n"
            "        expr: shop_unknown_total > 0\n",
            encoding="utf-8",
        )

        status, _, stderr = self.product.lint("--rules", str(extra_rules))

        self.assertEqual(status, 1)
        self.assertIn("alerts.yml:5: unknown metric 'shop_unknown_total'", stderr)

    def test_rejects_invalid_allowlist_entries(self) -> None:
        cases = {
            "shop_orders_total\nshop_orders_total\n": "duplicate metric name",
            "shop_orders_total counter\n": "optional 'histogram'",
            "shop-orders-total\n": "invalid metric name",
        }
        for content, message in cases.items():
            with self.subTest(content=content):
                self.product.write_allowlist(content)

                status, _, stderr = self.product.lint()

                self.assertEqual(status, 2)
                self.assertIn(message, stderr)

    def test_worker_queries_use_job_kind_with_a_scrape_job_selector(self) -> None:
        self.product.write_allowlist("")
        self.product.write_dashboard(
            'sum by (job_kind, outcome) (rate(worker_job_runs_total{job="worker"}[5m]))',
            "histogram_quantile(0.95, sum by (job_kind, le) "
            "(rate(worker_job_duration_seconds_bucket[5m])))",
        )
        status, _, stderr = self.product.lint()
        self.assertEqual(status, 0, stderr)

    def test_rejects_scrape_job_as_a_worker_handler_dimension(self) -> None:
        self.product.write_allowlist("")
        for label in ("job", "exported_job"):
            with self.subTest(label=label):
                self.product.write_dashboard(f"sum by ({label}) (rate(worker_job_runs_total[5m]))")
                status, _, stderr = self.product.lint()
                self.assertEqual(status, 1)
                self.assertIn("worker handler types must use job_kind", stderr)

    def test_no_catalog_allows_only_the_allowlist_and_up(self) -> None:
        self.product.write_allowlist("kube_namespace_labels\n")
        self.product.write_alert("up == 0 and on (namespace) kube_namespace_labels")
        self.product.write_dashboard("sum(rate(http_requests_total[5m]))")

        status, _, stderr = self.product.lint("--no-catalog")

        self.assertEqual(status, 1)
        self.assertIn("unknown metric 'http_requests_total'", stderr)
        self.assertNotIn("kube_namespace_labels", stderr)
        self.product.write_dashboard("up")
        status, _, stderr = self.product.lint("--no-catalog")
        self.assertEqual(status, 0, stderr)

    def test_the_cronjob_state_needs_no_allowlist(self) -> None:
        self.product.write_allowlist("")
        self.product.write_alert("kube_cronjob_status_active == 0")

        status, _, stderr = self.product.lint()

        self.assertEqual(status, 0, stderr)

    def test_third_party_names_never_reach_the_catalog_lint(self) -> None:
        self.product.write_allowlist("")
        self.product.write_alert("kube_namespace_labels > 0")

        status, _, stderr = self.product.lint()

        self.assertEqual(status, 1)
        self.assertIn("unknown metric 'kube_namespace_labels'", stderr)

    def test_log_queries_with_parsers_pass(self) -> None:
        self.product.write_allowlist("")
        self.product.write_dashboard(
            '{namespace="shop"} | logfmt | level="error" | line_format "{{.msg}}"',
            'sum by (route) (rate({app="api"} | json | unwrap duration_seconds(latency) [5m]))',
        )

        status, _, stderr = self.product.lint()

        self.assertEqual(status, 0, stderr)

    def test_rejects_alerts_without_a_runbook_url(self) -> None:
        self.product.write_allowlist("")
        self.product.write_alert("up == 0", runbook=None)

        status, _, stderr = self.product.lint()

        self.assertEqual(status, 1)
        self.assertIn("product.rules.yml:6: alert ProductStalled has no runbook_url", stderr)
        self.assertNotIn("product:orders:rate5m", stderr)

    def test_rejects_a_runbook_slug_without_a_file(self) -> None:
        self.product.write_allowlist("")
        self.product.write_alert("up == 0", runbook="RUNBOOK_BASE_URL/product-missing")

        status, _, stderr = self.product.lint()

        self.assertEqual(status, 1)
        self.assertIn("'RUNBOOK_BASE_URL/product-missing' does not resolve to a file", stderr)

    def test_resolves_relative_runbook_paths_against_the_repo_root(self) -> None:
        self.product.write_allowlist("")
        self.product.write_alert("up == 0", runbook="runbooks/product-stalled.md")
        repo_root = str(self.product.runbooks.parent)

        status, _, stderr = self.product.lint("--repo-root", repo_root)
        self.assertEqual(status, 0, stderr)

        self.product.write_alert("up == 0", runbook="runbooks/product-gone.md")
        status, _, stderr = self.product.lint("--repo-root", repo_root)
        self.assertEqual(status, 1)
        self.assertIn("'runbooks/product-gone.md' does not resolve to a file", stderr)

    def test_rejects_runbook_urls_outside_the_repository(self) -> None:
        self.product.write_allowlist("")
        self.product.write_alert("up == 0", runbook="https://wiki.example.com/product-stalled")

        status, _, stderr = self.product.lint()

        self.assertEqual(status, 1)
        self.assertIn("must be RUNBOOK_BASE_URL/<slug> or a path in the repository", stderr)

    def test_runbooks_are_checked_only_with_a_runbook_directory(self) -> None:
        self.product.write_alert("up == 0")

        status, _, stderr = run("--observability-root", str(self.product.root))
        self.assertEqual(status, 0, stderr)

        status, _, stderr = run(
            "--observability-root", str(self.product.root), "--runbooks", str(self.product.root)
        )
        self.assertEqual(status, 1)
        self.assertIn("'RUNBOOK_BASE_URL/product-stalled' does not resolve to a file", stderr)

    def test_checks_runbooks_and_metrics_in_the_product_rules_directory(self) -> None:
        self.product.write_allowlist("")
        self.product.write_alert("shop_unknown_total > 0", runbook=None, directory="rules")

        status, _, stderr = self.product.lint()

        self.assertEqual(status, 1)
        self.assertIn("unknown metric 'shop_unknown_total'", stderr)
        self.assertIn("alert ProductStalled has no runbook_url", stderr)

    def test_checks_runbooks_of_log_alerts(self) -> None:
        self.product.write_allowlist("")
        self.product.write_alert(
            'sum(count_over_time({app="shop"} |= "panic" [5m])) > 0',
            runbook="RUNBOOK_BASE_URL/log-missing",
            directory="loki-rules",
        )

        status, _, stderr = self.product.lint()

        self.assertEqual(status, 1)
        self.assertIn("'RUNBOOK_BASE_URL/log-missing' does not resolve to a file", stderr)

    def test_rejects_product_metrics_no_dashboard_or_alert_uses(self) -> None:
        self.product.write_allowlist(
            "shop_orders_total\nshop_refunds_total\nshop_checkout_duration_seconds histogram\n"
        )
        self.product.write_dashboard(
            "histogram_quantile(0.95, sum by (le) "
            "(rate(shop_checkout_duration_seconds_bucket[5m])))",
        )
        self.product.write_alert("rate(shop_orders_total[10m]) == 0")

        status, _, stderr = self.product.lint()

        self.assertEqual(status, 1)
        self.assertIn(
            "product metric 'shop_refunds_total' is not used by any dashboard or alert", stderr
        )
        self.assertNotIn("'shop_orders_total' is not used", stderr)
        self.assertNotIn("'shop_checkout_duration_seconds' is not used", stderr)

    def test_unused_product_metrics_pass_without_require_used(self) -> None:
        self.product.write_allowlist("shop_refunds_total\n")

        status, _, stderr = run(
            "--observability-root",
            str(self.product.root),
            "--allowlist",
            str(self.product.allowlist),
        )

        self.assertEqual(status, 0, stderr)

    def test_rejects_a_missing_observability_root(self) -> None:
        status, _, stderr = run("--observability-root", str(self.product.root / "missing"))

        self.assertEqual(status, 2)
        self.assertIn("observability root is not a directory", stderr)


if __name__ == "__main__":
    unittest.main()
