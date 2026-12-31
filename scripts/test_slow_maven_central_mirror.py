"""Resolves an artifact that only the mirror has, offline, from every place that names Central."""

import os
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

INIT_SCRIPT = Path(__file__).resolve().parent / "maven-central-mirror.init.gradle"
COORDINATE = "dev.example:mirrored:1.0.0"
POM = """<project><modelVersion>4.0.0</modelVersion>
<groupId>{group}</groupId><artifactId>{artifact}</artifactId><version>1.0.0</version>
<packaging>{packaging}</packaging></project>
"""
PRINT_REPOSITORIES = """
tasks.register('resolve') {
  def files = configurations.detachedConfiguration(dependencies.create('%s'))
  doLast { println 'RESOLVED=' + files.files*.name.join(',') }
}
""" % (COORDINATE + "@pom")
CENTRAL = "repositories { google(); mavenCentral() }\n"


@unittest.skipUnless(shutil.which("gradle"), "gradle is not installed")
class MavenCentralMirrorTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.mirror = self.root / "mirror"
        self.publish("dev.example", "mirrored", "pom")

    def publish(self, group: str, artifact: str, packaging: str) -> None:
        folder = self.mirror / group.replace(".", "/") / artifact / "1.0.0"
        folder.mkdir(parents=True)
        (folder / f"{artifact}-1.0.0.pom").write_text(
            POM.format(group=group, artifact=artifact, packaging=packaging)
        )

    def resolve(self, settings: str, build: str, *, mirrored: bool = True) -> tuple[int, str]:
        project = self.root / "project"
        project.mkdir(exist_ok=True)
        (project / "settings.gradle").write_text(settings)
        (project / "build.gradle").write_text(build)
        command = ["gradle", "--no-daemon", "--offline", "--console=plain", "-p", str(project)]
        command += ["--gradle-user-home", str(self.root / "gradle-home")]
        if mirrored:
            command += ["--init-script", str(INIT_SCRIPT)]
        result = run_process(
            [*command, "resolve"],
            env={**os.environ, "BAUKIT_MAVEN_CENTRAL_MIRROR": self.mirror.as_uri()},
            capture_output=True,
            text=True,
        )
        return result.returncode, result.stdout + result.stderr

    def test_a_project_repository(self) -> None:
        status, output = self.resolve("", CENTRAL + PRINT_REPOSITORIES)
        self.assertEqual(status, 0, output)
        self.assertIn("RESOLVED=mirrored-1.0.0.pom", output)

    def test_the_repositories_of_the_settings_and_of_a_build_script(self) -> None:
        settings = f"dependencyResolutionManagement {{ {CENTRAL} }}\n"
        dependencies = f"dependencies {{ classpath '{COORDINATE}@pom' }}"
        build = f"buildscript {{ {CENTRAL} {dependencies} }}\n"
        status, output = self.resolve(settings, build + PRINT_REPOSITORIES)
        self.assertEqual(status, 0, output)

    def test_a_subproject_with_the_repositories_of_the_root_project(self) -> None:
        app = self.root / "project/app"
        app.mkdir(parents=True)
        (app / "build.gradle").write_text(PRINT_REPOSITORIES)
        status, output = self.resolve("include 'app'\n", f"allprojects {{ {CENTRAL} }}\n")
        self.assertEqual(status, 0, output)
        self.assertIn("RESOLVED=mirrored-1.0.0.pom", output)

    def test_a_plugin_repository(self) -> None:
        self.publish("dev.example.empty", "dev.example.empty.gradle.plugin", "pom")
        settings = f"pluginManagement {{ {CENTRAL} }}\n"
        build = "plugins { id 'dev.example.empty' version '1.0.0' }\n"
        _status, output = self.resolve(settings, build + PRINT_REPOSITORIES)
        self.assertIn("does not provide a plugin with id 'dev.example.empty'", output)

    def test_central_comes_last_among_the_plugin_repositories(self) -> None:
        names = "repositories*.name.join(',')"
        repositories = "repositories { mavenCentral(); google(); gradlePluginPortal() }\n"
        settings = (
            f"pluginManagement {{ {repositories} }}\n"
            f"gradle.settingsEvaluated {{ println 'PLUGINS=' + it.pluginManagement.{names} }}\n"
        )
        build = (
            f"buildscript {{ {repositories} }}\n"
            f"println 'BUILDSCRIPT=' + buildscript.{names}\n" + CENTRAL + PRINT_REPOSITORIES
        )
        _status, output = self.resolve(settings, build)
        expected = "MavenCentralMirror,Google,Gradle Central Plugin Repository,MavenRepo"
        self.assertIn(f"PLUGINS={expected}\n", output)
        self.assertIn(f"BUILDSCRIPT={expected}\n", output)

    def test_without_the_script_the_artifact_is_missing(self) -> None:
        status, output = self.resolve("", CENTRAL + PRINT_REPOSITORIES, mirrored=False)
        self.assertNotEqual(status, 0)
        self.assertIn("No cached version of dev.example:mirrored:1.0.0", output)


if __name__ == "__main__":
    unittest.main()
