import tempfile
import unittest
from pathlib import Path

from process_runner import run_process
from test_strict_gate_helpers import gate_function

FUNCTIONS = ("use_base_revision", "step_images")
INPUTS = 'import sys\nprint(open("inputs").read(), end="")\nopen("base", "w").write(sys.argv[2])\n'


class StrictImagesStepTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.write("backend/Dockerfile", "FROM scratch\n")
        self.write("scripts/backend-image-inputs.py", INPUTS)
        self.write("scripts/backend-image-smoke.sh", 'echo "smoke on $1"\n')
        self.write("inputs", "")
        self.git("init", "--quiet", "--initial-branch=main")
        self.commit("base")
        self.base = self.git("rev-parse", "HEAD")

    def write(self, relative, text):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def git(self, *arguments):
        identity = ["-c", "user.name=test", "-c", "user.email=test@example.invalid"]
        result = run_process(
            ["git", *identity, *arguments],
            cwd=self.root,
            capture_output=True,
            text=True,
            check=True,
        )
        return result.stdout.strip()

    def commit(self, message):
        self.git("add", ".")
        self.git("commit", "--quiet", "--allow-empty", "-m", message)

    def step(self, mode="full", **environment):
        functions = "".join(map(gate_function, FUNCTIONS))
        script = (
            f"set -eu\ngate_mode={mode}\nhas_git_history=true\n"
            'count() { echo "count $*"; }\n'
            f"start_test_postgres() {{ test_postgres_container=gate-postgres; }}\n"
            f"{functions}step_images"
        )
        result = run_process(
            ["sh", "-c", script],
            cwd=self.root,
            capture_output=True,
            text=True,
            check=False,
            env={"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": str(self.root), **environment},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def test_without_a_changed_input_no_image_is_built(self):
        self.commit("second")
        for mode in ("full", "affected"):
            output = self.step(mode, BAUKIT_BASE_REVISION=self.base)
            self.assertNotIn("smoke on", output)
            self.assertIn(f"since {self.base}", output)
            self.assertIn("count skipped 1 image start", output)
        self.assertEqual((self.root / "base").read_text(), self.base)

    def test_a_changed_input_builds_and_starts_the_image(self):
        self.write("inputs", "backend/Cargo.lock\n")
        self.commit("second")
        for mode in ("full", "affected"):
            output = self.step(mode, BAUKIT_GATE_BASE=self.base)
            self.assertIn("backend/Cargo.lock\n", output)
            self.assertIn("smoke on gate-postgres\ncount checked 1 Dockerfiles\n", output)

    def test_a_full_gate_on_its_own_base_builds_the_image(self):
        self.assertIn("smoke on", self.step(BAUKIT_BASE_REVISION="HEAD"))
        self.assertNotIn("smoke on", self.step("affected", BAUKIT_BASE_REVISION="HEAD"))


if __name__ == "__main__":
    unittest.main()
