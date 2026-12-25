import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

SCRIPT = Path(__file__).resolve().parent / "check-apk-bundle.py"
SOURCE = "export const telemetry = 1;\n"
FAKE_BUILD = """
import pathlib, zipfile
installed = pathlib.Path("node_modules/@baukit/telemetry-native/dist/index.js")
kept = pathlib.Path("kept.bundle")
if not (kept.exists() and pathlib.Path("keeps-bundle").exists()):
    kept.write_bytes(b"" if pathlib.Path("drops-package").exists() else installed.read_bytes())
apk = pathlib.Path("android/app/build/outputs/apk/release/app-release.apk")
apk.parent.mkdir(parents=True, exist_ok=True)
with zipfile.ZipFile(apk, "w") as archive:
    archive.write(kept, "assets/index.android.bundle")
"""


class CheckApkBundleTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.mobile = Path(directory.name).resolve() / "mobile"
        self.package = self.mobile.parent / "packages/index.js"
        self.package.parent.mkdir()
        self.package.write_text(SOURCE)
        self.installed = self.mobile / "node_modules/@baukit/telemetry-native/dist/index.js"
        self.installed.parent.mkdir(parents=True)
        os.link(self.package, self.installed)
        scripts = self.mobile / "scripts/qa"
        scripts.mkdir(parents=True)
        (scripts / "build.py").write_text(FAKE_BUILD)
        (scripts / "build-android.sh").write_text(
            'set -eu\n[ "$BAUKIT_QA_APK_VARIANT" = release ]\n'
            f"{sys.executable} scripts/qa/build.py\n"
        )

    def check(self) -> subprocess.CompletedProcess[str]:
        return run_process(
            [sys.executable, str(SCRIPT), str(self.mobile)], text=True, capture_output=True
        )

    def test_an_apk_with_the_changed_file_passes_and_the_packages_stay_as_they_were(self) -> None:
        result = self.check()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed.read_text(), SOURCE)
        self.assertEqual(self.package.read_text(), SOURCE)

    def test_a_bundle_kept_from_the_first_build_fails_and_shows_both_texts(self) -> None:
        (self.mobile / "keeps-bundle").touch()
        result = self.check()
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertRegex(result.stderr, r"index\.js says: baukit-bundle-proof-second-")
        self.assertRegex(result.stderr, r"index\.android\.bundle says: baukit-bundle-proof-first-")
        self.assertEqual(self.package.read_text(), SOURCE)

    def test_an_app_that_does_not_load_the_package_fails_at_the_first_build(self) -> None:
        (self.mobile / "drops-package").touch()
        result = self.check()
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("first build:", result.stderr)
        self.assertIn("says: no marker at all", result.stderr)


if __name__ == "__main__":
    unittest.main()
