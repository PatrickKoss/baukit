import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "templates/backend/scripts/generate-provenance.py"
DIGEST = "ab" * 32
IMAGE = f"ghcr.io/example/shop-api@sha256:{DIGEST}"
COMMIT = "0123456789abcdef0123456789abcdef01234567"
REPOSITORY = "https://github.com/example/shop"
GITHUB = {
    "GITHUB_SERVER_URL": "https://github.com",
    "GITHUB_REPOSITORY": "example/shop",
    "GITHUB_WORKFLOW_REF": "example/shop/.github/workflows/release.yml@refs/heads/main",
    "GITHUB_REF": "refs/heads/main",
    "GITHUB_RUN_ID": "42",
    "GITHUB_RUN_ATTEMPT": "2",
}


def scrubbed_environment(extra: dict[str, str]) -> dict[str, str]:
    environment = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith(("GITHUB_", "BAUKIT_", "PRUEFSTAND_"))
    }
    environment["PYTHONDONTWRITEBYTECODE"] = "1"
    environment.update(extra)
    return environment


class GenerateProvenanceTest(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.output = Path(self.directory.name) / "shop-api.slsa.json"

    def tearDown(self) -> None:
        self.directory.cleanup()

    def generate(self, environment: dict[str, str], **overrides: str):
        arguments = {
            "--image": IMAGE,
            "--process": "api",
            "--repository": REPOSITORY,
            "--commit": COMMIT,
            "--output": str(self.output),
        } | overrides
        command = [sys.executable, str(SCRIPT)]
        for flag, value in arguments.items():
            command += [flag, value]
        return run_process(
            command,
            env=scrubbed_environment(environment),
            capture_output=True,
            text=True,
            check=False,
        )

    def test_github_run_records_builder_source_and_image(self) -> None:
        result = self.generate(GITHUB)
        self.assertEqual(result.returncode, 0, result.stderr)
        predicate = json.loads(self.output.read_text(encoding="utf-8"))
        definition = predicate["buildDefinition"]
        self.assertEqual(
            definition["buildType"],
            "https://github.com/PatrickKoss/baukit/blob/main/docs/guide/deploying.md#build-provenance",
        )
        self.assertEqual(
            definition["externalParameters"],
            {"repository": REPOSITORY, "process": "api", "ref": "refs/heads/main"},
        )
        self.assertEqual(
            definition["resolvedDependencies"],
            [{"uri": f"git+{REPOSITORY}@{COMMIT}", "digest": {"gitCommit": COMMIT}}],
        )
        details = predicate["runDetails"]
        self.assertEqual(
            details["builder"]["id"],
            "https://github.com/example/shop/.github/workflows/release.yml@refs/heads/main",
        )
        self.assertEqual(
            details["metadata"]["invocationId"],
            "https://github.com/example/shop/actions/runs/42/attempts/2",
        )
        self.assertRegex(details["metadata"]["startedOn"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
        self.assertEqual(
            details["byproducts"], [{"name": "image", "uri": IMAGE, "digest": {"sha256": DIGEST}}]
        )

    def test_local_run_names_the_local_builder(self) -> None:
        result = self.generate({})
        self.assertEqual(result.returncode, 0, result.stderr)
        predicate = json.loads(self.output.read_text(encoding="utf-8"))
        self.assertEqual(predicate["runDetails"]["builder"]["id"], "urn:baukit:builder:local")
        self.assertNotIn("invocationId", predicate["runDetails"]["metadata"])
        self.assertNotIn("ref", predicate["buildDefinition"]["externalParameters"])

    def test_tag_reference_is_refused(self) -> None:
        result = self.generate(GITHUB, **{"--image": "ghcr.io/example/shop-api:latest"})
        self.assertEqual(result.returncode, 2)
        self.assertIn("<repository>@sha256:<hex>", result.stderr)
        self.assertFalse(self.output.exists())

    def test_short_commit_is_refused(self) -> None:
        result = self.generate(GITHUB, **{"--commit": COMMIT[:12]})
        self.assertEqual(result.returncode, 2)
        self.assertIn("full 40 character", result.stderr)
        self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()
