import json
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/openapi-breaking.sh"
SPEC = "templates/backend/backend/openapi.json"
REMOVED_PROPERTY = "deleted"
REMOVED_FROM = "ItemChangeDto"


def git(repo: Path, *args: str) -> None:
    run_process(["git", "-C", str(repo), *args], check=True, capture_output=True)


def commit(repo: Path, *args: str) -> None:
    git(repo, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", *args)


def drop_response_property(spec: Path) -> None:
    document = json.loads(spec.read_text(encoding="utf-8"))
    schema = document["components"]["schemas"][REMOVED_FROM]
    del schema["properties"][REMOVED_PROPERTY]
    schema["required"] = [name for name in schema.get("required", []) if name != REMOVED_PROPERTY]
    spec.write_text(json.dumps(document, indent=2), encoding="utf-8")


class OpenApiBreakingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        run_process(
            [str(ROOT / "scripts/install-deploy-tools.sh"), "--only", "oasdiff"],
            check=True,
            capture_output=True,
            cwd=ROOT,
        )

    def release_repo(self, version: str) -> Path:
        repo = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, repo)
        (repo / "rust").mkdir()
        (repo / "rust/Cargo.toml").write_text(
            f'[workspace]\nmembers = []\n\n[workspace.package]\nversion = "{version}"\n',
            encoding="utf-8",
        )
        (repo / SPEC).parent.mkdir(parents=True)
        shutil.copy(ROOT / SPEC, repo / SPEC)
        git(repo, "init", "--quiet")
        git(repo, "add", ".")
        commit(repo, "-m", "release")
        git(repo, "tag", f"v{version}")
        return repo

    def run_script(self, repo: Path):
        report = repo / ".ci-gate/openapi-breaking.md"
        result = run_process(
            ["sh", str(SCRIPT)], cwd=repo, capture_output=True, text=True, check=False
        )
        return result, report.read_text(encoding="utf-8") if report.exists() else ""

    def commit_removed_field(self, repo: Path) -> None:
        drop_response_property(repo / SPEC)
        commit(repo, "-am", "drop")

    def test_unchanged_spec_reports_no_breaking_changes(self):
        repo = self.release_repo("0.4.0")
        commit(repo, "--allow-empty", "-m", "next")
        result, report = self.run_script(repo)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Breaking OpenAPI changes since v0.4.0", report)
        self.assertIn("No breaking changes.", report)

    def test_removed_response_field_is_reported_and_passes_on_0x(self):
        repo = self.release_repo("0.4.0")
        self.commit_removed_field(repo)
        result, report = self.run_script(repo)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"removed the required property `changes/items/{REMOVED_PROPERTY}`", report)

    def test_removed_response_field_fails_from_1_0(self):
        repo = self.release_repo("1.0.0")
        self.commit_removed_field(repo)
        result, report = self.run_script(repo)
        self.assertEqual(result.returncode, 1)
        self.assertIn(REMOVED_PROPERTY, report)
        self.assertIn("breaking OpenAPI changes since v1.0.0", result.stderr)


if __name__ == "__main__":
    unittest.main()
