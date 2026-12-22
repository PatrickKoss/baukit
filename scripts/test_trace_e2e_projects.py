import contextlib
import fcntl
import io
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import trace_e2e_projects as projects


class FakeDocker:
    """Holds labelled objects by kind and answers list, inspect and remove."""

    def __init__(self, objects: dict[str, dict[str, dict[str, str]]]) -> None:
        self.objects = objects
        self.removed: list[tuple[str, str]] = []
        self.failing: set[str] = set()

    def __call__(self, command: list[str], **_: object) -> subprocess.CompletedProcess[str]:
        arguments = command[1:]
        if "inspect" in arguments:
            return self.answer(json.dumps(self.objects[arguments[0]][arguments[-1]]))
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
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        environment = mock.patch.dict(os.environ, XDG_CACHE_HOME=str(self.root / "cache"))
        environment.start()
        self.addCleanup(environment.stop)

    def product(self, name: str) -> dict[str, str]:
        """The labels a run of the product `name` gives its objects."""
        product = self.root / "work" / name
        product.mkdir(parents=True)
        labels = projects.product_labels(product)
        lock = Path(labels[projects.LOCK_LABEL])
        lock.parent.mkdir(parents=True, exist_ok=True)
        lock.touch()
        return labels

    def deleted(self, name: str, **changed: str | None) -> dict[str, str]:
        labels = self.product(name)
        Path(labels[projects.LABEL]).rmdir()
        for label, value in changed.items():
            key = getattr(projects, label)
            labels.pop(key)
            if value is not None:
                labels[key] = value
        return labels

    def sweep(self, docker: FakeDocker) -> str:
        output = io.StringIO()
        with (
            mock.patch.object(projects, "run_process", docker),
            contextlib.redirect_stderr(output),
        ):
            projects.main(["sweep"])
        return output.getvalue()

    def assert_kept(self, labels: dict[str, str]) -> str:
        docker = FakeDocker({"container": {"a": labels}, "volume": {"b": labels}})
        output = self.sweep(docker)
        self.assertEqual(docker.removed, [])
        return output

    def test_only_objects_of_a_deleted_product_are_removed(self) -> None:
        gone, present = self.deleted("gone"), self.product("present")
        kinds = ("container", "network", "volume", "image")
        docker = FakeDocker(
            {kind: {f"{kind}-gone": gone, f"{kind}-kept": present} for kind in kinds}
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
        self.assertIn("removed volume volume-gone of the deleted product", output)

    def test_an_object_that_cannot_be_removed_does_not_stop_the_sweep(self) -> None:
        gone = self.deleted("gone")
        docker = FakeDocker({"container": {"a": gone, "b": gone}})
        docker.failing.add("a")
        output = self.sweep(docker)
        self.assertEqual(docker.removed, [("rm", "b")])
        self.assertIn("could not remove container a", output)

    def test_an_object_of_another_host_or_user_is_kept(self) -> None:
        self.assert_kept(self.deleted("other-host", HOST_LABEL="0123456789abcdef"))
        self.assert_kept(self.deleted("no-host", HOST_LABEL=None))
        labels = self.deleted("other-user")
        with mock.patch.object(projects.os, "getuid", return_value=os.getuid() + 1):
            self.assert_kept(labels)

    def test_a_machine_without_an_id_sweeps_nothing(self) -> None:
        with mock.patch.object(projects, "MACHINE_ID", self.root / "no-machine-id"):
            output = self.assert_kept(self.deleted("gone", HOST_LABEL=""))
        self.assertIn("no id", output)

    def test_a_product_whose_mount_is_away_is_kept(self) -> None:
        for name, device in (("unmounted", "1"), ("no-device", None)):
            labels = self.deleted(name, DEVICE_LABEL=device)
            output = self.assert_kept(labels)
            self.assertEqual(
                output,
                f"kept what belongs to {labels[projects.LABEL]}: it is missing, but its device "
                "differs. To remove by hand: "
                "docker ps --all --filter label=dev.baukit.trace-e2e.product\n",
            )
            self.assertEqual(self.assert_kept({**labels, projects.HOST_LABEL: "other"}), "")

    def test_a_directory_that_cannot_be_read_is_kept(self) -> None:
        labels = self.deleted("gone")
        stat = os.stat

        def refuse(path: Path) -> os.stat_result:
            if str(path) == labels[projects.LABEL]:
                raise PermissionError
            return stat(path)

        with mock.patch.object(projects.os, "stat", refuse):
            self.assert_kept(labels)

    def test_a_renamed_product_is_kept_while_its_run_holds_the_lock(self) -> None:
        labels = self.product("before")
        product = Path(labels[projects.LABEL])
        with open(labels[projects.LOCK_LABEL], "rb") as run:
            fcntl.flock(run, fcntl.LOCK_SH)
            product.rename(product.with_name("after"))
            output = self.assert_kept(labels)
        self.assertIn("a run may still use", output)
        docker = FakeDocker({"container": {"a": labels}})
        self.sweep(docker)
        self.assertEqual(docker.removed, [("rm", "a")])

    def test_a_product_without_its_lock_file_is_kept(self) -> None:
        labels = self.deleted("gone")
        Path(labels[projects.LOCK_LABEL]).unlink()
        self.assert_kept(labels)
        self.assert_kept(self.deleted("no-lock", LOCK_LABEL=None))


class LabelTest(unittest.TestCase):
    def test_everything_the_project_creates_gets_the_product(self) -> None:
        config = {
            "services": {"api": {"build": {"context": "."}}, "postgres": {"image": "postgres"}},
            "networks": {"default": None, "shared": {"external": True}},
            "volumes": {"data": {}},
        }
        labels = {"labels": {projects.LABEL: "/work/a$$b"}}
        self.assertEqual(
            projects.label_override(config, {projects.LABEL: "/work/a$b"}),
            {
                "services": {"api": {**labels, "build": labels}, "postgres": labels},
                "networks": {"default": labels},
                "volumes": {"data": labels},
            },
        )


if __name__ == "__main__":
    unittest.main()
