import json
import os
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "deploy/platform/e2e/trace-fixture.sh"
FAKE_BAUKIT = """#!/bin/sh
find "$4" -name '*.ndjson' | sort | while read -r file; do echo "ok    $file"; done
"""


def sync_line(event: str, **state: int) -> str:
    return json.dumps({"model": "SyncPull", "event": event, "state": state})


class CollectTests(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.out = self.root / "out"
        self.marks = self.root / "artifacts/traces"
        self.marks.mkdir(parents=True)
        self.trace("JobLease", "worker-a-0", "{}")
        self.trace("SyncPull", "api-old-0", sync_line("WriteOne", counter=7))
        self.baukit = self.root / "baukit"
        self.baukit.write_text(FAKE_BAUKIT)
        self.baukit.chmod(0o755)

    def trace(self, model: str, name: str, *lines: str) -> Path:
        path = self.out / "traces" / model / f"{name}.ndjson"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("".join(f"{line}\n" for line in lines))
        return path

    def evicted(self, *pods: str) -> None:
        (self.marks / "rel.evicted").write_text("".join(f"{pod}\n" for pod in pods))

    def run_script(self, *args: str) -> tuple[int, str]:
        env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith(("BAUKIT_", "TLA2TOOLS"))
        }
        env["BAUKIT_E2E_ARTIFACTS"] = str(self.root / "artifacts")
        env["BAUKIT_E2E_BAUKIT_BIN"] = str(self.baukit)
        result = run_process(
            ["bash", str(SCRIPT), *args], capture_output=True, text=True, env=env, timeout=60
        )
        return result.returncode, result.stdout + result.stderr

    def left_out(self) -> list[str]:
        status, output = self.run_script("check-traces", "rel", str(self.out))
        self.assertEqual(status, 0, output)
        left = sorted(path.name for path in (self.out / "left-out").glob("*"))
        for name in left:
            self.assertIn(f"left out {name}: ", output)
            self.assertNotIn(name, (self.out / "collect.log").read_text())
        self.assertIn("api-old-0", (self.out / "collect.log").read_text())
        return left

    def test_the_worker_has_an_id_the_model_knows(self) -> None:
        status, values = self.run_script("values", "rel", "db")
        self.assertEqual(status, 0, values)
        self.assertIn("\n    WORKER__WORKER_ID: w1\n", values)

    def test_the_replacement_of_an_evicted_api_pod_is_left_out(self) -> None:
        self.evicted("old", "worker-pod")
        self.trace("SyncPull", "api-write-0", sync_line("WriteOne", counter=8))
        self.trace("SyncPull", "api-pull-0", sync_line("Begin", hi=7))
        self.assertEqual(self.left_out(), ["api-pull-0.ndjson", "api-write-0.ndjson"])

    def test_nothing_is_left_out_without_an_eviction(self) -> None:
        self.trace("SyncPull", "api-new-0", sync_line("WriteOne", counter=8))
        self.assertEqual(self.left_out(), [])

    def test_a_replacement_that_repeats_or_loses_revisions_is_checked(self) -> None:
        self.evicted("old")
        self.trace("SyncPull", "api-repeat-0", sync_line("WriteOne", counter=7))
        self.trace("SyncPull", "api-stale-0", sync_line("Begin", hi=6))
        self.trace("SyncPull", "api-reset-0", sync_line("WriteOne", counter=1))
        self.assertEqual(self.left_out(), [])

    def test_nothing_is_left_out_when_the_evicted_pod_left_no_trace(self) -> None:
        self.evicted("gone")
        self.trace("SyncPull", "api-new-0", sync_line("WriteOne", counter=8))
        self.assertEqual(self.left_out(), [])

    def test_a_broken_trace_of_the_evicted_pod_fails(self) -> None:
        self.evicted("old")
        self.baukit.write_text('#!/bin/sh\necho "FAIL  $4/SyncPull/x"\necho "line 2: x"\nexit 1\n')
        status, output = self.run_script("check-traces", "rel", str(self.out))
        self.assertEqual(status, 1)
        self.assertIn("line 2: x", output)


if __name__ == "__main__":
    unittest.main()
