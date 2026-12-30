"""The engine entry test with a fake container, a fake phone and a fake Maestro."""

from __future__ import annotations

import os
import shlex
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

from process_runner import run_process, start_process

REPOSITORY = Path(__file__).resolve().parents[1]
FLOWS = "examples/expo-device-conformance/maestro/engine"
QA = "templates/mobile/mobile/scripts/qa"
SCRIPTS = (
    "android-engine-entry-test.sh",
    "check-gradle-deprecations.py",
    "engine_entry_server.py",
    "expo-android-conformance.sh",
    "expo-conformance.sh",
    "gradle-retry.sh",
    "own-session.sh",
    "process_runner.py",
    "stop_signals.py",
)
BROKEN_TEXT = (
    "Tap on id: sqlite...app: GET /result?sqlite failed: Error: "
    "record prefix is exact and keeps the order of all IDs: "
    "The local database contains an invalid record.; "
    "record prefix that ends with the last character: "
    "The local database contains an invalid record."
)
DEADLINE_SECONDS = 20
TERMINATED = 128 + signal.SIGTERM

RUN_FLOW = """flow="$(basename "${!#}" .yaml)"
echo "$flow" >> "$ROOT/flows"
[[ "${HANGS:-}" != "$flow" ]] || { touch "$ROOT/hangs"; exec sleep 60; }
if [[ " ${FAILS:-} " == *" $flow "* ]]; then echo "${FAILS_WITH:-Assertion is false}"; exit 1; fi
"""
DOCKER = f"""printf 'docker %q' "$1" >> "$ROOT/docker"; printf ' %q' "${{@:2}}" >> "$ROOT/docker"
echo >> "$ROOT/docker"
case "$1" in
  image) [[ -z "${{NO_IMAGE:-}}" ]] ;;
  exec) {RUN_FLOW} ;;
esac
"""
COREPACK = """case "$*" in
  *" prebuild "*)
    mkdir -p "$EXAMPLE/android/app/src/main"
    printf '%s\\n' '#!/usr/bin/env bash' 'cd "$(dirname "$0")/app"' \\
      'mkdir -p build/outputs/apk/debug' \\
      'cp src/main/assets/index.android.bundle build/outputs/apk/debug/app-debug.apk' \\
      > "$EXAMPLE/android/gradlew"
    chmod +x "$EXAMPLE/android/gradlew"
    ;;
  *" export:embed "*)
    while [[ "$1" != --entry-file ]]; do shift; done
    echo "bundle of $2" > "$4"
    ;;
esac
"""
BOOT = """
expo_android_boot() {
  android_serial=emulator-5554
  echo boot >> "$ROOT/adb"
}
"""


class EngineEntryTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.scripts = self.root / "scripts"
        self.scripts.mkdir()
        for name in SCRIPTS:
            shutil.copy(REPOSITORY / "scripts" / name, self.scripts)
        shutil.copytree(REPOSITORY / QA, self.root / QA)
        shutil.copytree(REPOSITORY / FLOWS, self.root / FLOWS)
        with (self.scripts / "expo-android-conformance.sh").open("a") as conformance:
            conformance.write(BOOT)
        self.write_script(self.scripts / "android-sdk-setup.sh", "")
        self.example = self.root / "examples/expo-device-conformance"
        self.checks = {path.stem for path in (self.root / FLOWS).glob("*.yaml")}
        self.apk = self.root / "app.apk"
        self.apk.write_text("apk")
        self.reports = self.root / "reports"
        for name in ("platform-tools/adb", "emulator/emulator"):
            self.write_script(self.root / "sdk" / name, 'echo "$*" >> "$ROOT/adb"\n')
        (self.root / "sdk/emulator/source.properties").write_text("Pkg.Revision=37.3.10\n")
        (self.root / "maestro-home/lib").mkdir(parents=True)
        self.write_script(self.root / "maestro-home/bin/maestro", RUN_FLOW)
        tools = self.root / "tools"
        self.write_script(tools / "docker", DOCKER)
        self.write_script(tools / "corepack", COREPACK)
        (tools / "maestro").symlink_to(self.root / "maestro-home/bin/maestro")
        settings = {
            name: value for name, value in os.environ.items() if not name.startswith("BAUKIT_")
        }
        self.environment = settings | {
            "ANDROID_HOME": str(self.root / "sdk"),
            "ANDROID_SDK_ROOT": str(self.root / "sdk"),
            "BAUKIT_ENGINE_ENTRY_CGROUP_PARENT": "tests.slice",
            "BAUKIT_GATE_TEST_REPORT_DIR": str(self.reports),
            "EXAMPLE": str(self.example),
            "HOME": str(self.root / "home"),
            "PATH": f"{tools}:{self.root}/sdk/platform-tools:{os.environ['PATH']}",
            "PYTHONDONTWRITEBYTECODE": "1",
            "ROOT": str(self.root),
            "XDG_CACHE_HOME": str(self.root / "cache"),
        }

    def write_script(self, path: Path, body: str) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"#!/usr/bin/env bash\nset -euo pipefail\n{body}")
        path.chmod(0o755)

    def command(self, *arguments: str) -> list[str]:
        return ["bash", str(self.scripts / "android-engine-entry-test.sh"), *arguments]

    def run_script(self, *arguments: str, **settings: str):
        return run_process(
            self.command(*arguments),
            env=self.environment | settings,
            capture_output=True,
            text=True,
            check=False,
        )

    def lines(self, name: str) -> list[str]:
        path = self.root / name
        return path.read_text().splitlines() if path.exists() else []

    def docker_calls(self, action: str) -> list[list[str]]:
        calls = [shlex.split(line)[1:] for line in self.lines("docker")]
        return [call for call in calls if call[0] == action]

    def assert_container_is_gone(self) -> None:
        started = self.docker_calls("run")[0]
        name = started[started.index("--name") + 1]
        self.assertIn(["rm", "--force", "--volumes", name, f"{name}-wifi"], self.docker_calls("rm"))

    def test_apksim_passes_and_names_its_known_failure(self) -> None:
        result = self.run_script("apksim", str(self.apk), FAILS="sqlite", FAILS_WITH=BROKEN_TEXT)

        self.assertEqual(result.returncode, 0, result.stderr)
        lines = result.stdout.splitlines()
        self.assertRegex(lines[0], r"^qa: Android engine apksim \d+\.\d+\.\d+$")
        self.assertEqual(lines[-1], lines[0])
        self.assertEqual(set(self.lines("flows")), self.checks)
        for check in self.checks - {"sqlite"}:
            self.assertIn(f"PASS {check}", lines)
        self.assertIn("KNOWN sqlite (apksim breaks characters above U+FFFF", result.stdout)
        self.assertIn("11 of 12 checks passed, failed: none, known failures: sqlite", result.stdout)
        self.assertEqual((self.reports / "android-engine.txt").read_text().strip(), lines[0])
        self.assertIn("KNOWN sqlite", (self.reports / "engine-entry.txt").read_text())
        self.assert_container_is_gone()

    def test_the_container_has_no_way_out_and_stays_in_its_limits_and_slice(self) -> None:
        result = self.run_script("apksim", str(self.apk), FAILS="sqlite", FAILS_WITH=BROKEN_TEXT)

        self.assertEqual(result.returncode, 0, result.stderr)
        started, wifi = self.docker_calls("run")
        self.assertRegex(started[-2], r"^baukit-apksim:[0-9a-f]{12}$")
        for option, value in (
            ("--network", "none"),
            ("--cgroup-parent", "tests.slice"),
            ("--cpus", "4"),
            ("--memory", "6g"),
            ("--memory-swap", "6g"),
        ):
            self.assertEqual(started[started.index(option) + 1], value)
        self.assertFalse({"-e", "--env", "--env-file", "--privileged"} & set(started))
        volumes = [started[at + 1] for at, word in enumerate(started) if word == "--volume"]
        self.assertTrue(all(volume.endswith(":ro") for volume in volumes), volumes)
        name = started[started.index("--name") + 1]
        self.assertEqual(wifi[wifi.index("--network") + 1], f"container:{name}")
        self.assertEqual(wifi[wifi.index("--cgroup-parent") + 1], "tests.slice")

    def test_a_failing_check_fails_the_run_and_the_others_still_run(self) -> None:
        result = self.run_script(
            "apksim",
            str(self.apk),
            FAILS="timers endless-spinner sqlite",
            FAILS_WITH=BROKEN_TEXT,
        )

        self.assertEqual(result.returncode, 1)
        self.assertEqual(set(self.lines("flows")), self.checks)
        self.assertIn("FAIL timers (log ", result.stdout)
        self.assertIn(
            "The deciding checks are timers animation-frames, failed: timers", result.stdout
        )
        self.assertIn("failed: timers endless-spinner, known failures: sqlite", result.stdout)
        self.assert_container_is_gone()

    def test_sqlite_on_apksim_fails_for_any_other_result(self) -> None:
        for other in (
            "Assertion is false",
            "app: GET /result?sqlite failed: Error: record order: wrong",
            f"{BROKEN_TEXT}; record order: wrong",
            BROKEN_TEXT.replace("Error: ", "Error: record order: wrong; "),
        ):
            with self.subTest(other):
                result = self.run_script("apksim", str(self.apk), FAILS="sqlite", FAILS_WITH=other)
                self.assertEqual(result.returncode, 1)
                self.assertIn("failed: sqlite, known failures: none", result.stdout)

    def test_sqlite_that_passes_on_apksim_fails_until_its_known_failure_is_gone(self) -> None:
        result = self.run_script("apksim", str(self.apk))

        self.assertEqual(result.returncode, 1)
        self.assertIn("FAIL sqlite (passes now, so remove its known failure", result.stdout)

    def test_the_known_failure_of_apksim_is_a_failure_on_google(self) -> None:
        result = self.run_script("google", str(self.apk), FAILS="sqlite", FAILS_WITH=BROKEN_TEXT)

        self.assertEqual(result.returncode, 1)
        self.assertIn("failed: sqlite, known failures: none", result.stdout)

    def test_only_the_spinner_check_gets_a_silent_server(self) -> None:
        self.run_script("apksim", str(self.apk))

        modes = {call[-1]: call[6] for call in self.docker_calls("exec")}
        silent = {flow for flow, mode in modes.items() if mode == "silent"}
        self.assertEqual(silent, {"/test/flows/endless-spinner.yaml"})
        self.assertEqual(set(modes.values()), {"answering", "silent"})

    def test_apksim_without_a_slice_starts_nothing(self) -> None:
        result = self.run_script("apksim", str(self.apk), BAUKIT_ENGINE_ENTRY_CGROUP_PARENT="")

        self.assertNotEqual(result.returncode, 0)
        self.assertIn("BAUKIT_ENGINE_ENTRY_CGROUP_PARENT", result.stderr)
        self.assertEqual(self.lines("docker"), [])

    def test_apksim_without_its_image_names_the_build_command_and_starts_nothing(self) -> None:
        result = self.run_script("apksim", str(self.apk), NO_IMAGE="1")

        self.assertEqual(result.returncode, 1)
        self.assertIn("android-apksim-image.sh build", result.stderr)
        self.assertEqual(self.docker_calls("run"), [])

    def test_an_unknown_engine_and_a_missing_apk_start_nothing(self) -> None:
        for arguments in (("gogle",), (), ("apksim", str(self.root / "missing.apk"))):
            with self.subTest(arguments):
                self.assertEqual(self.run_script(*arguments).returncode, 2)
        self.assertEqual(self.lines("docker") + self.lines("adb"), [])

    def test_a_stopped_run_removes_its_container(self) -> None:
        run = start_process(
            self.command("apksim", str(self.apk)),
            env=self.environment | {"HANGS": "text-input"},
            stdout=subprocess.DEVNULL,
        )
        self.addCleanup(run.kill)
        deadline = time.monotonic() + DEADLINE_SECONDS
        while not (self.root / "hangs").exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        run.terminate()

        self.assertEqual(run.wait(DEADLINE_SECONDS), TERMINATED)
        self.assert_container_is_gone()

    def test_google_runs_the_same_checks_on_the_emulator(self) -> None:
        result = self.run_script("google", str(self.apk))

        self.assertEqual(result.returncode, 0, result.stderr)
        lines = result.stdout.splitlines()
        self.assertEqual(lines[0], "qa: Android engine google 37.3.10")
        self.assertEqual(lines[-1], lines[0])
        self.assertEqual(set(self.lines("flows")), self.checks)
        self.assertIn(f"-s emulator-5554 install -r {self.apk}", self.lines("adb"))
        self.assertRegex("\n".join(self.lines("adb")), r"reverse tcp:18080 tcp:\d+")
        self.assertEqual(self.lines("docker"), [])

    def test_without_an_apk_it_builds_the_entry_app_with_its_bundle_inside(self) -> None:
        result = self.run_script("google")

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        apk = self.example / "artifacts/engine-entry.apk"
        self.assertEqual(apk.read_text(), "bundle of src/engine-entry/index.ts\n")
        self.assertIn(f"-s emulator-5554 install -r {apk}", self.lines("adb"))
        bundle = self.example / "android/app/src/main/assets/index.android.bundle"
        self.assertFalse(bundle.exists())

    def test_a_failed_build_prints_its_output_and_starts_no_engine(self) -> None:
        self.write_script(self.scripts / "android-sdk-setup.sh", "echo no SDK here; exit 1\n")

        result = self.run_script("apksim")

        self.assertEqual(result.returncode, 1)
        self.assertIn("no SDK here", result.stderr)
        self.assertEqual(self.docker_calls("run"), [])


class EngineEntryServerTest(unittest.TestCase):
    ASK = (
        "import sys, urllib.request as r;"
        "print(r.urlopen(f'http://127.0.0.1:{sys.argv[1]}/start%20now', timeout=1).read())"
    )

    def serve(self, mode: str, *command: str, limit: str = "20"):
        with tempfile.TemporaryDirectory() as directory:
            adb = Path(directory) / "adb"
            adb.write_text(f'#!/bin/sh\necho "${{5#tcp:}}" > {directory}/port\n')
            adb.chmod(0o755)
            return run_process(
                [
                    "python3",
                    str(REPOSITORY / "scripts/engine_entry_server.py"),
                    mode,
                    *("--device", "emulator-5554", "--device-port", "18080", "--limit", limit),
                    *("--", "sh", "-c", *command, directory),
                ],
                env=os.environ | {"PATH": f"{directory}:{os.environ['PATH']}"},
                capture_output=True,
                text=True,
                check=False,
            )

    def ask(self) -> str:
        return f'exec python3 -c {shlex.quote(self.ASK)} "$(cat "$0/port")"'

    def test_an_answering_server_answers_and_prints_the_request(self) -> None:
        result = self.serve("answering", self.ask())

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("b'ok'", result.stdout)
        self.assertIn("app: GET /start now", result.stdout)

    def test_a_silent_server_takes_the_request_and_never_answers(self) -> None:
        result = self.serve("silent", self.ask())

        self.assertEqual(result.returncode, 1)
        self.assertIn("timed out", result.stderr)
        self.assertIn("app: GET /start now", result.stdout)

    def test_it_ends_with_the_status_of_the_command(self) -> None:
        self.assertEqual(self.serve("answering", "exit 7").returncode, 7)

    def test_a_command_over_the_limit_ends_with_124(self) -> None:
        result = self.serve("answering", "sleep 60", limit="0.2")

        self.assertEqual(result.returncode, 124)


if __name__ == "__main__":
    unittest.main()
