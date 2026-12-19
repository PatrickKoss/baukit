"""Builds small Gradle projects to verify shared local/remote build cache and ccache wiring."""

import os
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
CMAKE_BUILD_SCRIPT = """
class FakeCmake {
  final List<String> arguments = []
  void arguments(String... args) { arguments.addAll(args) }
}
class FakeExternalNativeBuild {
  final FakeCmake cmake = new FakeCmake()
}
class FakeDefaultConfig {
  final FakeExternalNativeBuild externalNativeBuild = new FakeExternalNativeBuild()
}
class FakeAndroidExtension {
  final FakeDefaultConfig defaultConfig = new FakeDefaultConfig()
}
def androidExt = extensions.create('android', FakeAndroidExtension)
%s
tasks.register('printCmakeArgs') {
  doLast {
    println 'CMAKE_ARGS=' + androidExt.defaultConfig.externalNativeBuild.cmake.arguments.join(',')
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


CLEAN_PATH_TOOLS = (
    "gradle",
    "java",
    "sh",
    "bash",
    "uname",
    "xargs",
    "dirname",
    "basename",
    "readlink",
    "sed",
    "tr",
    "awk",
    "grep",
    "expr",
    "pwd",
    "ls",
    "env",
    "cat",
    "mkdir",
    "rm",
    "cp",
    "mv",
    "which",
    "tput",
)


def _java_home() -> str:
    return str(Path(shutil.which("java")).resolve().parents[1])


def _clean_path_without_ccache(directory: Path) -> Path:
    directory.mkdir(parents=True, exist_ok=True)
    for name in CLEAN_PATH_TOOLS:
        found = shutil.which(name)
        if found is not None:
            (directory / name).symlink_to(found)
    return directory


@unittest.skipUnless(shutil.which("gradle"), "gradle is not installed")
class GradleBuildCacheTests(unittest.TestCase):
    def base_env(self, root: Path, *, extra_path: Path | None = None) -> dict[str, str]:
        gradle_dir = str(Path(shutil.which("gradle")).parent)
        path_parts = [gradle_dir, "/usr/local/bin", "/usr/bin", "/bin"]
        if extra_path is not None:
            path_parts.insert(0, str(extra_path))
        return {
            "PATH": os.pathsep.join(path_parts),
            "HOME": str(root),
            "JAVA_HOME": _java_home(),
        }

    def build(self, root, checkout, *, remote, local_cache: Path | None = None):
        """The outcome of every task in one checkout."""
        project = root / checkout
        project.mkdir()
        (project / "settings.gradle").write_text("rootProject.name = 'app'\n")
        names = ", ".join(f"'{name}'" for name in (*CHECKOUT_PATH_TASKS, *RELOCATABLE_TASKS))
        (project / "build.gradle").write_text(BUILD_SCRIPT % names)
        host_script = root / "host.init.gradle"
        host_script.write_text(HOST_INIT_SCRIPT % (root / "shared") if remote else "")
        command = ["gradle", "--no-daemon", "--build-cache", "--console=plain"]
        command += ["--warning-mode", "all"]
        command += ["--gradle-user-home", str(root / "gradle-home"), "-p", str(project)]
        command += ["--init-script", str(INIT_SCRIPT), "--init-script", str(host_script)]
        environment = {
            **self.base_env(root),
            "BAUKIT_QA_GRADLE_BUILD_CACHE": str(local_cache or (root / f"{checkout}-local")),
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

    def run_cmake_project(
        self,
        root: Path,
        checkout: str,
        *,
        with_ccache: bool,
        no_ccache_env: str | None = None,
        extra_setup: str = "",
    ) -> list[str]:
        project = root / checkout
        project.mkdir()
        (project / "settings.gradle").write_text("rootProject.name = 'cmake-app'\n")
        (project / "build.gradle").write_text(CMAKE_BUILD_SCRIPT % extra_setup)
        extra_path: Path | None = None
        if with_ccache:
            extra_path = root / f"{checkout}-bin"
            extra_path.mkdir()
            ccache = extra_path / "ccache"
            ccache.write_text('#!/bin/sh\nexec "$@"\n', encoding="utf-8")
            ccache.chmod(0o755)
        environment = self.base_env(root, extra_path=extra_path)
        if not with_ccache:
            clean_bin = _clean_path_without_ccache(root / f"{checkout}-no-ccache-bin")
            environment["PATH"] = str(clean_bin)
        if no_ccache_env is not None:
            environment["BAUKIT_NO_CCACHE"] = no_ccache_env
        command = [
            "gradle",
            "--no-daemon",
            "--console=plain",
            "--warning-mode",
            "all",
            "--gradle-user-home",
            str(root / "gradle-home"),
            "-p",
            str(project),
            "--init-script",
            str(INIT_SCRIPT),
            "printCmakeArgs",
        ]
        result = run_process(command, env=environment, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for line in result.stdout.splitlines():
            if line.startswith("CMAKE_ARGS="):
                raw = line.removeprefix("CMAKE_ARGS=").strip()
                return raw.split(",") if raw else []
        self.fail(f"CMAKE_ARGS line missing from gradle output:\n{result.stdout}")

    def test_a_remote_cache_gets_no_output_with_checkout_paths(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            self.build(root, "first", remote=True)
            second = self.build(root, "second", remote=True)
        self.assertEqual({second[name] for name in RELOCATABLE_TASKS}, {"FROM-CACHE"})
        self.assertEqual({second[name] for name in CHECKOUT_PATH_TASKS}, {""})

    def test_a_shared_local_cache_gets_no_output_with_checkout_paths(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            shared_local = root / "shared-local"
            self.build(root, "first", remote=False, local_cache=shared_local)
            second = self.build(root, "second", remote=False, local_cache=shared_local)
        self.assertEqual({second[name] for name in RELOCATABLE_TASKS}, {"FROM-CACHE"})
        self.assertEqual({second[name] for name in CHECKOUT_PATH_TASKS}, {""})

    def test_ccache_wiring_respects_path_opt_out_and_existing_launchers(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            with_ccache = self.run_cmake_project(root, "enabled", with_ccache=True)
            disabled = self.run_cmake_project(root, "disabled", with_ccache=True, no_ccache_env="1")
            without_ccache = self.run_cmake_project(root, "missing", with_ccache=False)
            preserved = self.run_cmake_project(
                root,
                "preserved",
                with_ccache=True,
                extra_setup=(
                    "androidExt.defaultConfig.externalNativeBuild.cmake"
                    ".arguments('-DCMAKE_C_COMPILER_LAUNCHER=sccache')"
                ),
            )
        self.assertEqual(
            with_ccache,
            [
                "-DCMAKE_C_COMPILER_LAUNCHER=ccache",
                "-DCMAKE_CXX_COMPILER_LAUNCHER=ccache",
            ],
        )
        self.assertEqual(disabled, [])
        self.assertEqual(without_ccache, [])
        self.assertEqual(
            preserved,
            [
                "-DCMAKE_C_COMPILER_LAUNCHER=sccache",
                "-DCMAKE_CXX_COMPILER_LAUNCHER=ccache",
            ],
        )


if __name__ == "__main__":
    unittest.main()
