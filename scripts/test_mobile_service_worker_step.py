import os
import re
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from test_strict_gate_helpers import COUNT_STUBS, ROOT, gate_function

WORKFLOW = ROOT / "templates/common/.github/workflows/ci.yml"
BUILD_SCRIPT = ROOT / "templates/mobile/mobile/scripts/build-tracked-worker.sh"
CURRENT = "current worker\n"
STALE = "stale worker\n"
TRACKED_WORKER = "mobile/public/baukit-pwa-worker.js"
IGNORED_WORKER = "mobile/dist/baukit-pwa-worker.js"
# Only the two worker scripts write or compare the file at WORKER; the export does nothing.
FAKE_COREPACK = f"""#!/bin/sh
case "$*" in
  *build:sw:check) printf '{CURRENT[:-1]}\\n' | cmp - "$WORKER" ;;
  *build:sw) mkdir -p "$(dirname "$WORKER")" && printf '{CURRENT[:-1]}\\n' > "$WORKER" ;;
esac
"""


def rendered(template):
    """The text for a product whose mobile app serves the PWA, without its template tags."""
    return re.sub(r"\{%.*?%\}", "", template)


class WorkerStepCases:
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.write("bin/corepack", FAKE_COREPACK)
        (self.root / "bin/corepack").chmod(0o755)
        self.write("mobile/.gitignore", "dist/\n")
        self.write("mobile/app.txt", "app\n")
        self.write(f"mobile/scripts/{BUILD_SCRIPT.name}", rendered(BUILD_SCRIPT.read_text()))
        self.git("init", "--quiet")

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def git(self, *arguments):
        identity = ["-c", "user.name=test", "-c", "user.email=test@example.com"]
        return run_process(
            ["git", *identity, *arguments],
            cwd=self.root,
            check=True,
            capture_output=True,
            text=True,
        ).stdout

    def commit(self):
        self.git("add", "--all")
        self.git("commit", "--quiet", "--message", "state")

    def run_step(self, worker):
        return run_process(
            ["sh", "-c", self.commands()],
            cwd=self.root,
            env={
                "PATH": f"{self.root}/bin:{os.environ['PATH']}",
                "WORKER": str(self.root / worker),
            },
            check=False,
            capture_output=True,
            text=True,
        )

    def test_a_stale_committed_worker_fails_and_is_named(self):
        self.write(TRACKED_WORKER, STALE)
        self.commit()
        result = self.run_step(TRACKED_WORKER)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn(TRACKED_WORKER, result.stderr)
        self.assertIn("corepack pnpm --dir mobile run build:sw", result.stderr)

    def test_a_current_committed_worker_passes(self):
        self.write(TRACKED_WORKER, CURRENT)
        self.commit()
        result = self.run_step(TRACKED_WORKER)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_rebuilt_worker_passes_before_its_commit(self):
        self.write(TRACKED_WORKER, STALE)
        self.commit()
        self.write(TRACKED_WORKER, CURRENT)
        self.write("mobile/app.txt", "another change\n")
        before = self.git("status", "--porcelain")
        result = self.run_step(TRACKED_WORKER)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.git("status", "--porcelain"), before)

    def test_a_worker_in_the_ignored_export_passes(self):
        self.write(IGNORED_WORKER, STALE)
        self.commit()
        result = self.run_step(IGNORED_WORKER)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_repository_without_an_index_passes(self):
        self.assertFalse((self.root / ".git/index").exists())
        result = self.run_step(TRACKED_WORKER)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_failed_build_fails_the_step(self):
        self.write("bin/corepack", '#!/bin/sh\ncase "$*" in *build:sw) exit 7 ;; esac\n')
        self.commit()
        result = self.run_step(IGNORED_WORKER)
        self.assertEqual(result.returncode, 7, result.stderr)


class GateStepTests(WorkerStepCases, unittest.TestCase):
    def commands(self):
        return (
            "set -eu\nmanifest_value() { echo true; }\npnpm_package=pnpm\nworkers=1\n"
            + COUNT_STUBS
            + rendered(gate_function("step_mobile_service_worker"))
            + "step_mobile_service_worker"
        )


class WorkflowStepTests(WorkerStepCases, unittest.TestCase):
    def commands(self):
        step = re.search(
            r"name: Export and verify the mobile PWA\n +run: \|\n((?: {10}.*\n)+)",
            WORKFLOW.read_text(),
        )
        assert step, "the workflow has no step for the mobile PWA"
        return "set -e\ncd mobile\n" + step.group(1)


class StoppedBuildTest(unittest.TestCase):
    def test_a_stopped_build_leaves_no_folder_behind(self):
        for name, status in (("HUP", 129), ("INT", 130), ("TERM", 143)):
            with self.subTest(signal=name), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / "temporary").mkdir()
                (root / "mobile").mkdir()
                script = root / BUILD_SCRIPT.name
                script.write_text(rendered(BUILD_SCRIPT.read_text()))
                run_process(["git", "init", "--quiet"], cwd=root, check=True)
                result = run_process(
                    ["sh", str(script), "sh", "-c", f"kill -{name} $PPID"],
                    cwd=root,
                    env={"PATH": os.environ["PATH"], "TMPDIR": str(root / "temporary")},
                    check=False,
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(result.returncode, status, result.stderr)
                self.assertEqual(list((root / "temporary").iterdir()), [])


if __name__ == "__main__":
    unittest.main()
