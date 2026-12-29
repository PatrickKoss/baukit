from __future__ import annotations

import contextlib
import copy
import io
import tempfile
import unittest
from pathlib import Path

import check_collector_replicas as ccr
import helm_yaml

COLLECTOR = Path(__file__).resolve().parents[1] / "observability-stack/otel-collector.yaml"
SHIPPED = helm_yaml.parse_documents(helm_yaml.split_documents(COLLECTOR.read_text()))


def deployment(objects: list[dict]) -> dict:
    [found] = [obj for obj in objects if obj.get("kind") == "Deployment"]
    return found


def autoscaler(kind: str, target: dict) -> dict:
    return {
        "kind": kind,
        "metadata": {"name": "scale-up", "namespace": "observability"},
        "spec": {"scaleTargetRef": target},
    }


class CollectorReplicasTest(unittest.TestCase):
    def setUp(self) -> None:
        self.objects = copy.deepcopy(SHIPPED)
        self.collector = deployment(self.objects)

    def assert_problem(self, text: str) -> None:
        problems, checked = ccr.check(self.objects)
        self.assertEqual(checked, 1)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn(text, problems[0])

    def test_the_shipped_collector_passes(self) -> None:
        self.assertEqual(ccr.check(self.objects), ([], 1))

    def test_a_second_replica_fails(self) -> None:
        self.collector["spec"]["replicas"] = 2
        self.assert_problem("observability/otel-collector samples at the tail and has 2 replicas")

    def test_a_rolling_update_fails(self) -> None:
        del self.collector["spec"]["strategy"]
        self.assert_problem("strategy RollingUpdate")

    def test_a_daemon_set_fails(self) -> None:
        self.collector["kind"] = "DaemonSet"
        self.assert_problem("is a DaemonSet")

    def test_an_autoscaler_fails(self) -> None:
        target = {"kind": "Deployment", "name": "otel-collector"}
        self.objects.append(autoscaler("HorizontalPodAutoscaler", target))
        self.assert_problem("target of HorizontalPodAutoscaler scale-up")

    def test_a_keda_target_without_a_kind_fails(self) -> None:
        self.objects.append(autoscaler("ScaledObject", {"name": "otel-collector"}))
        self.assert_problem("target of ScaledObject scale-up")

    def test_a_collector_without_tail_sampling_may_scale(self) -> None:
        for obj in self.objects:
            if obj.get("kind") == "ConfigMap":
                obj["data"] = {"config.yaml": "processors:\n  batch: {}\n"}
        self.collector["spec"]["replicas"] = 3
        self.assertEqual(ccr.check(self.objects), ([], 0))


class RenderedTest(unittest.TestCase):
    def run_check(self, text: str) -> tuple[int, str]:
        stderr = io.StringIO()
        with (
            tempfile.TemporaryDirectory() as directory,
            contextlib.redirect_stderr(stderr),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            (Path(directory) / "base-observability-stack.yaml").write_text(text)
            code = ccr.main(["--rendered", directory])
        return code, stderr.getvalue()

    def test_the_shipped_file_passes(self) -> None:
        self.assertEqual(self.run_check(COLLECTOR.read_text()), (0, ""))

    def test_a_patched_replica_count_fails(self) -> None:
        code, stderr = self.run_check(
            COLLECTOR.read_text().replace("\n  replicas: 1\n", "\n  replicas: 2\n")
        )
        self.assertEqual(code, 1)
        self.assertIn("base-observability-stack.yaml: observability/otel-collector", stderr)

    def test_a_render_without_a_sampling_collector_fails(self) -> None:
        code, stderr = self.run_check("kind: Namespace\nmetadata:\n  name: observability\n")
        self.assertEqual(code, 1)
        self.assertIn("no collector with tail_sampling", stderr)


if __name__ == "__main__":
    unittest.main()
