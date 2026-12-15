from __future__ import annotations

import contextlib
import io
import tempfile
import unittest
from pathlib import Path

import check_dropped_series as cds

STACK = """apiVersion: helm.toolkit.fluxcd.io/v2
kind: HelmRelease
spec:
  values:
    kubeApiServer:
      serviceMonitor:
        metricRelabelings:
          - action: drop
            regex: apiserver_request_duration_seconds_bucket;(0\\\\.15)
            sourceLabels: [__name__, le]
          - action: drop
            regex: (apiserver_watch_list|etcd_request_duration)(_[a-z]+)*_bucket
            sourceLabels: [__name__]
    kubelet:
      serviceMonitor:
        metricRelabelings:
          - action: drop
            regex: (apiserver|workqueue)_.*
            sourceLabels: [__name__]
"""
KYVERNO = """apiVersion: v1
kind: ConfigMap
data:
  values.yaml: |
    admissionController:
      serviceMonitor:
        metricRelabelings:
          - action: drop
            regex: kyverno_policy_execution_duration_seconds_bucket
            sourceLabels: [__name__]
"""
RULE = """groups:
  - name: apiserver
    rules:
      - alert: Slow
        expr: {expr}
"""


class DroppedSeriesTest(unittest.TestCase):
    def run_check(self, expr: str) -> tuple[int, str]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for source, text in zip(cds.DROP_SOURCES, (STACK, KYVERNO), strict=True):
                (root / source).parent.mkdir(parents=True, exist_ok=True)
                (root / source).write_text(text)
            rendered = root / "rendered"
            rendered.mkdir()
            (rendered / "chart.yaml").write_text(RULE.format(expr=expr))
            errors = io.StringIO()
            with contextlib.redirect_stderr(errors), contextlib.redirect_stdout(io.StringIO()):
                status = cds.main(["--rendered", str(rendered), "--repo-root", str(root)])
            return status, errors.getvalue()

    def test_rule_reading_a_dropped_bucket_fails(self) -> None:
        status, errors = self.run_check(
            "histogram_quantile(0.99, rate(etcd_request_duration_seconds_bucket[5m])) > 1"
        )
        self.assertEqual(status, 1)
        self.assertIn("reads etcd_request_duration_seconds_bucket", errors)

    def test_embedded_chart_values_drops_count(self) -> None:
        status, errors = self.run_check(
            "rate(kyverno_policy_execution_duration_seconds_bucket[5m]) > 1"
        )
        self.assertEqual(status, 1)
        self.assertIn("kyverno_policy_execution_duration_seconds_bucket", errors)

    def test_sum_and_count_of_a_dropped_histogram_pass(self) -> None:
        status, errors = self.run_check(
            "rate(etcd_request_duration_seconds_sum[5m])"
            " / rate(etcd_request_duration_seconds_count[5m]) > 1"
        )
        self.assertEqual((status, errors), (0, ""))

    def test_bucket_drop_limited_by_le_does_not_count(self) -> None:
        status, errors = self.run_check("rate(apiserver_request_duration_seconds_bucket[5m]) > 1")
        self.assertEqual((status, errors), (0, ""))

    def test_a_kubelet_drop_counts_only_for_a_query_of_that_job(self) -> None:
        status, errors = self.run_check('workqueue_depth{job="kubelet", metrics_path="/metrics"}')
        self.assertEqual(status, 1)
        self.assertIn("reads workqueue_depth", errors)
        for query in (
            'workqueue_depth{job="apiserver"}',
            'workqueue_depth{job=~"apiserver|kubelet"}',
            'workqueue_depth{namespace="flux-system"}',
            "sum(workqueue_depth)",
        ):
            with self.subTest(query):
                self.assertEqual(self.run_check(query), (0, ""))


if __name__ == "__main__":
    unittest.main()
