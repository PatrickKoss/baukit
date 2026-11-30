import json
import os
import stat
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/sbom.sh"
FAKE_TRIVY = """#!/bin/sh
printf '%s\\n' "$*" >> "$TRIVY_LOG"
if [ "$1" = sbom ] && [ -n "$TRIVY_FAIL" ]; then exit 1; fi
while [ $# -gt 0 ]; do
  if [ "$1" = --output ] && [ "$2" != /dev/null ]; then
    printf '{"bomFormat":"CycloneDX","specVersion":"1.7"}' > "$2"
  fi
  shift
done
"""


class SbomScriptTest(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        self.trivy = self.root / "trivy"
        self.trivy.write_text(FAKE_TRIVY, encoding="utf-8")
        self.trivy.chmod(self.trivy.stat().st_mode | stat.S_IXUSR)
        self.log = self.root / "trivy.log"
        self.out = self.root / "sbom"

    def tearDown(self) -> None:
        self.directory.cleanup()

    def run_script(self, **extra: str):
        env = {**os.environ, "TRIVY": str(self.trivy), "TRIVY_LOG": str(self.log), **extra}
        return run_process(
            ["bash", str(SCRIPT), "--out", str(self.out), "--version", "v1.2.3"],
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )

    def test_writes_one_sbom_per_workspace_and_the_vex_document(self) -> None:
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        for workspace in ("rust", "cli", "typescript"):
            self.assertTrue((self.out / f"baukit-{workspace}.cdx.json").is_file())
        calls = self.log.read_text().splitlines()
        self.assertEqual(sum(call.startswith("fs ") for call in calls), 3)
        self.assertEqual(sum(call.startswith("sbom ") for call in calls), 3)
        self.assertTrue(all("--format cyclonedx" in c for c in calls if c.startswith("fs ")))
        vex = json.loads((self.out / "baukit.openvex.json").read_text())
        products = {p["@id"] for s in vex["statements"] for p in s["products"]}
        self.assertEqual(products, {"pkg:github/PatrickKoss/baukit@1.2.3"})

    def test_fails_when_trivy_rejects_an_sbom(self) -> None:
        result = self.run_script(TRIVY_FAIL="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.out / "baukit.openvex.json").exists())


if __name__ == "__main__":
    unittest.main()
