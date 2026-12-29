from __future__ import annotations

import contextlib
import copy
import io
import tempfile
import unittest
from pathlib import Path

import check_service_graph as csg
import helm_yaml

COLLECTOR = Path(__file__).resolve().parents[1] / "observability-stack/otel-collector.yaml"
SHIPPED = helm_yaml.parse_documents(helm_yaml.split_documents(COLLECTOR.read_text()))
SERVICE_GRAPH_ARGUMENT = "--config=/etc/otelcol-contrib/service-graph.yaml"


class ServiceGraphTest(unittest.TestCase):
    def setUp(self) -> None:
        self.objects = copy.deepcopy(SHIPPED)
        [deployment] = [obj for obj in self.objects if obj.get("kind") == "Deployment"]
        [self.container] = deployment["spec"]["template"]["spec"]["containers"]

    def test_the_shipped_collector_passes(self) -> None:
        self.assertEqual(csg.check(self.objects), ([], 1))

    def test_another_collector_version_fails(self) -> None:
        self.container["image"] = self.container["image"].replace(csg.READ_AGAINST, "0.999.0")
        problems, checked = csg.check(self.objects)
        self.assertEqual(checked, 1)
        self.assertIn("runs service_graph in collector 0.999.0", problems[0])

    def test_an_image_without_a_tag_fails(self) -> None:
        self.container["image"] = "docker.io/otel/opentelemetry-collector-contrib@sha256:00"
        self.assertIn("without a tag", csg.check(self.objects)[0][0])

    def test_a_collector_without_the_argument_may_take_any_version(self) -> None:
        self.container["args"].remove(SERVICE_GRAPH_ARGUMENT)
        self.container["image"] = self.container["image"].replace(csg.READ_AGAINST, "0.999.0")
        self.assertEqual(csg.check(self.objects), ([], 0))

    def test_a_render_without_the_connector_fails(self) -> None:
        stderr = io.StringIO()
        with (
            tempfile.TemporaryDirectory() as directory,
            contextlib.redirect_stderr(stderr),
        ):
            (Path(directory) / "base.yaml").write_text("kind: Namespace\nmetadata:\n  name: a\n")
            self.assertEqual(csg.main(["--rendered", directory]), 1)
        self.assertIn("no collector with service_graph", stderr.getvalue())


if __name__ == "__main__":
    unittest.main()
