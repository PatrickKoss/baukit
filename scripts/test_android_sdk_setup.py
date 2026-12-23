import os
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parent.parent


class AndroidSdkSetupTest(unittest.TestCase):
    def test_new_and_existing_avds_use_two_cores_without_duplicate_keys(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            sdk = root / "sdk"
            avds = root / "avds"
            tools = sdk / "cmdline-tools/13114758/bin"
            tools.mkdir(parents=True)
            (tools / "sdkmanager").write_text("#!/bin/sh\nexit 0\n")
            (tools / "avdmanager").write_text("""#!/bin/sh
mkdir -p "$ANDROID_AVD_HOME/test.avd"
touch "$ANDROID_AVD_HOME/test.ini"
printf 'hw.cpu.ncore = 1\nhw.cpu.ncore=4\n' > "$ANDROID_AVD_HOME/test.avd/config.ini"
printf 'hw.gpu.mode=auto\n' >> "$ANDROID_AVD_HOME/test.avd/config.ini"
""")
            for tool in tools.iterdir():
                tool.chmod(0o755)
            environment = {
                **os.environ,
                "ANDROID_HOME": str(sdk),
                "ANDROID_SDK_ROOT": str(sdk),
                "ANDROID_AVD_HOME": str(avds),
                "BAUKIT_ANDROID_AVD": "test",
            }
            for _ in range(2):
                result = run_process(
                    ["bash", str(ROOT / "scripts/android-sdk-setup.sh")],
                    env=environment,
                    text=True,
                    capture_output=True,
                    check=False,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(
                    (avds / "test.avd/config.ini").read_text().splitlines(),
                    ["hw.gpu.mode=auto", "hw.cpu.ncore=2"],
                )

    def test_native_gate_and_ci_builds_set_the_loopback_gradle_property(self) -> None:
        result = run_process(
            ["make", "-n", "native-android-gate"],
            cwd=ROOT,
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("scripts/qa/build-android.sh", result.stdout)
        self.assertIn("BAUKIT_QA_SKIP_BUILD=1", result.stdout)
        self.assertIn("--warning-mode all", result.stdout)
        commands = [
            (ROOT / path).read_text()
            for path in (
                ".github/workflows/ci.yml",
                "templates/common/.github/workflows/native.yml",
            )
        ]
        for command in commands:
            gradle_lines = [
                line
                for line in command.splitlines()
                if "gradlew" in line and "assembleDebug" in line
            ]
            self.assertTrue(gradle_lines, command)
            for line in gradle_lines:
                self.assertIn("-PreactNativeDevServerIp=127.0.0.1", line)

    def test_every_in_process_kotlin_build_gives_the_gradle_jvm_the_same_memory(self) -> None:
        scripts = {
            path: (ROOT / path).read_text()
            for path in (
                "templates/mobile/mobile/scripts/qa/build-android.sh",
                "templates/common/.github/workflows/native.yml",
                "scripts/expo-android-conformance.sh",
            )
        }
        for path, script in scripts.items():
            with self.subTest(path=path):
                builds = script.count("-Pkotlin.compiler.execution.strategy=in-process")
                memory = "-Dorg.gradle.jvmargs=-Xmx4096m -XX:MaxMetaspaceSize=1536m "
                self.assertGreater(builds, 0)
                self.assertEqual(script.count(memory), builds)

    def test_strict_gate_debug_build_sets_the_loopback_gradle_property(self) -> None:
        script = (ROOT / "templates/mobile/mobile/scripts/qa/build-android.sh").read_text()
        definition = script[script.index("gradle=(") : script.index(")", script.index("gradle=("))]
        self.assertIn("gradlew", definition)
        self.assertIn("-PreactNativeDevServerIp=127.0.0.1", definition)
        self.assertIn("-Pkotlin.compiler.execution.strategy=in-process", definition)
        self.assertIn(
            '"${gradle[@]}" --stacktrace '
            '-PreactNativeArchitectures="$architecture" assembleDebug assembleRelease',
            script,
        )


if __name__ == "__main__":
    unittest.main()
