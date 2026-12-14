"""Builds one small Gradle project in two checkouts that share a remote build cache."""

import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
INIT_SCRIPT = ROOT / "templates/mobile/mobile/scripts/qa/build-cache.init.gradle"
CHECKOUT_PATH_TASKS = (
    "processReleaseMainManifest",
    "processDebugManifest",
    "mergeReleaseResources",
    "packageDebugResources",
    "verifyReleaseResources",
    "compileDebugLibraryResources",
    "extractReleaseNativeSymbolTables",
)
RELOCATABLE_TASKS = ("compileReleaseKotlin", "processReleaseResources")
BUILD_SCRIPT = """
@CacheableTask
abstract class Writes extends DefaultTask {
  @Input abstract Property<String> getText()
  @OutputFile abstract RegularFileProperty getOutput()
  @TaskAction void write() { output.get().asFile.text = text.get() }
}
[%s].each { name ->
  tasks.register(name, Writes) {
    text = 'same input'
    output = layout.buildDirectory.file(name)
  }
}
"""
HOST_INIT_SCRIPT = """
settingsEvaluated { settings ->
  settings.buildCache {
    remote(DirectoryBuildCache) {
      directory = new File('%s')
      push = true
    }
  }
}
"""


@unittest.skipUnless(shutil.which("gradle"), "gradle is not installed")
class GradleBuildCacheTests(unittest.TestCase):
    def build(self, root, checkout, *, remote):
        """The outcome of every task in one checkout, with an empty local cache."""
        project = root / checkout
        project.mkdir()
        (project / "settings.gradle").write_text("rootProject.name = 'app'\n")
        names = ", ".join(f"'{name}'" for name in (*CHECKOUT_PATH_TASKS, *RELOCATABLE_TASKS))
        (project / "build.gradle").write_text(BUILD_SCRIPT % names)
        host_script = root / "host.init.gradle"
        host_script.write_text(HOST_INIT_SCRIPT % (root / "shared") if remote else "")
        command = ["gradle", "--no-daemon", "--build-cache", "--console=plain"]
        command += ["--gradle-user-home", str(root / "gradle-home"), "-p", str(project)]
        command += ["--init-script", str(INIT_SCRIPT), "--init-script", str(host_script)]
        environment = {
            "PATH": f"{Path(shutil.which('gradle')).parent}:/usr/local/bin:/usr/bin:/bin",
            "HOME": str(root),
            "BAUKIT_QA_GRADLE_BUILD_CACHE": str(root / f"{checkout}-local"),
            "JAVA_HOME": str(Path(shutil.which("java")).resolve().parents[1]),
        }
        result = run_process(
            [*command, *CHECKOUT_PATH_TASKS, *RELOCATABLE_TASKS],
            env=environment,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        lines = [line.split() for line in result.stdout.splitlines() if line.startswith("> Task")]
        return {words[2].lstrip(":"): " ".join(words[3:]) for words in lines}

    def test_a_remote_cache_gets_no_output_with_checkout_paths(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            self.build(root, "first", remote=True)
            second = self.build(root, "second", remote=True)
        self.assertEqual({second[name] for name in RELOCATABLE_TASKS}, {"FROM-CACHE"})
        self.assertEqual({second[name] for name in CHECKOUT_PATH_TASKS}, {""})

    def test_without_a_remote_cache_the_checkout_keeps_every_task(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            self.build(root, "first", remote=False)
            shutil.rmtree(root / "first")
            again = self.build(root, "first", remote=False)
        self.assertEqual(set(again.values()), {"FROM-CACHE"})


if __name__ == "__main__":
    unittest.main()
