import contextlib
import io
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import trace_e2e_projects as projects


class FakeDocker:
    """Holds labelled objects by kind and answers list, inspect and remove."""

    def __init__(self, objects: dict[str, dict[str, str]]) -> None:
        self.objects = objects
        self.removed: list[tuple[str, str]] = []
        self.failing: set[str] = set()

    def __call__(self, command: list[str], **_: object) -> subprocess.CompletedProcess[str]:
        arguments = command[1:]
        if "inspect" in arguments:
            return self.answer(self.objects[arguments[0]][arguments[-1]])
        if "--filter" in arguments:
            assert arguments[-1] == f"label={projects.LABEL}", arguments
            kind = "container" if arguments[0] == "ps" else arguments[0]
            return self.answer("\n".join(self.objects.get(kind, {})))
        identifier = arguments[-1]
        if identifier in self.failing:
            return subprocess.CompletedProcess(command, 1, "", "in use")
        self.removed.append((arguments[0], identifier))
        return self.answer("")

    @staticmethod
    def answer(text: str) -> subprocess.CompletedProcess[str]:
        return subprocess.CompletedProcess([], 0, text + "\n", "")


class SweepTest(unittest.TestCase):
    def sweep(self, docker: FakeDocker) -> str:
        output = io.StringIO()
        with (
            mock.patch.object(projects, "run_process", docker),
            contextlib.redirect_stderr(output),
        ):
            projects.main(["sweep"])
        return output.getvalue()

    def test_only_objects_of_a_deleted_product_are_removed(self) -> None:
        with tempfile.TemporaryDirectory() as product:
            kinds = ("container", "network", "volume", "image")
            docker = FakeDocker(
                {
                    kind: {
                        f"{kind}-gone": f"{product}/deleted",
                        f"{kind}-kept": product,
                        f"{kind}-blank": "",
                    }
                    for kind in kinds
                }
            )
            output = self.sweep(docker)
        self.assertEqual(
            docker.removed,
            [
                ("rm", "container-gone"),
                ("network", "network-gone"),
                ("volume", "volume-gone"),
                ("image", "image-gone"),
            ],
        )
        self.assertIn(f"removed volume volume-gone of the deleted product {product}", output)

    def test_an_object_that_cannot_be_removed_does_not_stop_the_sweep(self) -> None:
        docker = FakeDocker({"container": {"a": "/no/such/product", "b": "/no/such/product"}})
        docker.failing.add("a")
        output = self.sweep(docker)
        self.assertEqual(docker.removed, [("rm", "b")])
        self.assertIn("could not remove container a", output)

    def test_a_directory_that_cannot_be_read_is_not_gone(self) -> None:
        with mock.patch.object(projects.os, "stat", side_effect=PermissionError):
            self.assertFalse(projects.is_gone("/home/other/product"))


class LabelTest(unittest.TestCase):
    def test_everything_the_project_creates_gets_the_product(self) -> None:
        config = {
            "services": {"api": {"build": {"context": "."}}, "postgres": {"image": "postgres"}},
            "networks": {"default": None, "shared": {"external": True}},
            "volumes": {"data": {}},
        }
        labels = {"labels": {projects.LABEL: "/work/a$$b"}}
        self.assertEqual(
            projects.label_override(config, str(Path("/work/a$b"))),
            {
                "services": {"api": {**labels, "build": labels}, "postgres": labels},
                "networks": {"default": labels},
                "volumes": {"data": labels},
            },
        )


if __name__ == "__main__":
    unittest.main()
