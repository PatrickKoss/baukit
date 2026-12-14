import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parent.parent
INSTALLER = ROOT / "agent-skills" / "install.sh"
SKILLS = ROOT / "agent-skills" / "skills"
RENDERED = "baukit-plan"
WITH_CASES = "baukit-alert-triage"


def install(target: Path) -> subprocess.CompletedProcess[str]:
    return run_process(
        ["bash", str(INSTALLER), "--target", str(target), "--claude"],
        capture_output=True,
        text=True,
        check=False,
    )


class InstallerTest(unittest.TestCase):
    def setUp(self) -> None:
        self.target = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.target)
        self.skills = self.target / ".claude" / "skills"
        self.skills.mkdir(parents=True)

    def test_keeps_a_skill_that_baukit_new_rendered(self) -> None:
        shutil.copytree(SKILLS / RENDERED, self.skills / RENDERED)

        result = install(self.target)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"kept {RENDERED}, rendered by baukit new", result.stdout)
        self.assertFalse((self.skills / RENDERED).is_symlink())
        self.assertFalse((self.skills / RENDERED / ".baukit-agent-skill").exists())
        self.assertTrue((self.skills / "baukit-review").is_symlink())

    def test_keeps_a_rendered_skill_without_its_recorded_cases(self) -> None:
        self.assertTrue((SKILLS / WITH_CASES / "evals").is_dir())
        shutil.copytree(
            SKILLS / WITH_CASES, self.skills / WITH_CASES, ignore=shutil.ignore_patterns("evals")
        )

        result = install(self.target)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"kept {WITH_CASES}, rendered by baukit new", result.stdout)

    def test_refuses_a_rendered_skill_that_differs_from_the_checkout(self) -> None:
        shutil.copytree(SKILLS / RENDERED, self.skills / RENDERED)
        skill_file = self.skills / RENDERED / "SKILL.md"
        skill_file.write_text(skill_file.read_text() + "\nlocal edit\n")

        result = install(self.target)

        self.assertEqual(result.returncode, 1)
        self.assertIn("docs/guide/upgrading.md", result.stderr)
        self.assertEqual(sorted(p.name for p in self.skills.iterdir()), [RENDERED])

    def test_refuses_a_foreign_skill_directory(self) -> None:
        (self.skills / RENDERED).mkdir()
        (self.skills / RENDERED / "SKILL.md").write_text("mine\n")

        result = install(self.target)

        self.assertEqual(result.returncode, 1)
        self.assertIn("refusing to overwrite", result.stderr)


if __name__ == "__main__":
    unittest.main()
