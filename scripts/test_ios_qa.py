import json
import os
import plistlib
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process, start_process
from test_android_qa import TEMPLATES, render

MAKE_TIMEOUT_SECONDS = 60
SYSTEM_TOOLS = (
    *("awk", "bash", "cat", "cut", "dirname", "env", "grep", "head", "make", "mkdir", "python3"),
    *("rm", "sh", "sleep", "tail", "touch", "tr"),
)
MAESTRO_PIN = "2.14.0"
GIB_IN_KIB = 1048576
RUNTIMES = """\
== Runtimes ==
iOS 27.2 (27.2 - 25B5) - com.apple.CoreSimulator.SimRuntime.iOS-27-2
"""


def device_type(name):
    return {
        "name": name,
        "identifier": f"com.apple.CoreSimulator.SimDeviceType.{name.replace(' ', '-')}",
    }


def runtime(version, *devices, system="iOS"):
    return {
        "identifier": f"com.apple.CoreSimulator.SimRuntime.{system}-{version.replace('.', '-')}",
        "version": version,
        "isAvailable": True,
        "supportedDeviceTypes": [device_type(name) for name in devices],
    }


class IosQaTests(unittest.TestCase):
    """Runs the generated iOS scripts with stand-ins for the commands only a Mac has."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.mobile = self.root / "mobile"
        self.scripts = self.mobile / "scripts/qa"
        self.scripts.mkdir(parents=True)
        self.tools = self.root / "tools"
        self.tools.mkdir()
        self.events = self.root / "events"
        self.events.touch()
        for name in SYSTEM_TOOLS:
            (self.tools / name).symlink_to(shutil.which(name))
        self.environment = {
            "PATH": str(self.tools),
            "HOME": str(self.root),
            "EVENTS": str(self.events),
        }
        self.tool("uname", "echo Darwin")

    def tool(self, name, body):
        path = self.tools / name
        path.unlink(missing_ok=True)
        path.write_text(f"#!/bin/bash\n{body}\n")
        path.chmod(0o755)

    def template(self, name, *, backend=False):
        source = render((TEMPLATES / "scripts/qa" / name).read_text(), backend)
        (self.scripts / name).write_text(source)

    def run_script(self, name, *arguments):
        return run_process(
            ["bash", str(self.scripts / name), *arguments],
            env=self.environment,
            capture_output=True,
            text=True,
        )


class IosSetupTests(IosQaTests):
    def setUp(self):
        super().setUp()
        for name in ("ios-setup.sh", "install-maestro.sh"):
            self.template(name, backend=True)
        self.tool("sw_vers", "echo 27.0.1")
        self.tool("xcodebuild", "echo 'Xcode 27.2'")
        self.tool("xcrun", f"cat <<'LIST'\n{RUNTIMES}LIST")
        self.tool("pod", "echo 1.17.0")
        self.tool("node", "echo v26.15.1")
        self.tool("corepack", "echo 0.36.0")
        self.tool("java", "echo 'openjdk version \"25.0.5\" 2026-10-20' >&2")
        self.tool("maestro", f"echo {MAESTRO_PIN}")
        self.tool("cargo", "echo 'cargo 1.100.1'")
        self.tool("docker", "exit 0")
        self.tool("brew", "exit 0")
        self.free_gib(100)

    def free_gib(self, size):
        header = "Filesystem 1024-blocks Used Available Capacity Mounted"
        row = f"/dev/disk3s5 1 1 {size * GIB_IN_KIB} 1% /"
        self.tool("df", f"echo '{header}'; echo '{row}'")

    def assert_only_missing(self, item, fix):
        result = self.run_script("ios-setup.sh")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertEqual(result.stderr.count("qa: missing "), 1, result.stderr)
        self.assertIn(f"qa: missing {item}", result.stderr)
        self.assertIn(f"fix: {fix}", result.stderr)

    def test_a_complete_mac_passes(self):
        result = self.run_script("ios-setup.sh")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, "")

    def test_each_absent_command_is_named_with_its_fix(self):
        for command, item, fix in (
            ("pod", "CocoaPods", "brew install cocoapods"),
            ("node", "Node.js 24 or newer (found none)", "brew install node"),
            ("corepack", "Corepack", "npm install --global corepack@"),
            ("java", "Java 17 or newer", "brew install --cask temurin@"),
            ("maestro", f"Maestro {MAESTRO_PIN}", f"bash {self.scripts}/install-maestro.sh"),
            ("cargo", "Rust", "brew install rustup"),
            ("docker", "Docker", "brew install --cask docker-desktop"),
            ("python3", "python3", "xcode-select --install"),
        ):
            with self.subTest(command=command):
                hidden = self.root / command
                (self.tools / command).rename(hidden)
                self.assert_only_missing(item, fix)
                hidden.rename(self.tools / command)

    def test_a_tool_that_is_too_old_or_not_running_is_named(self):
        for command, body, item in (
            ("node", "echo v22.1.0", "Node.js 24 or newer (found v22.1.0)"),
            ("java", "echo 'java version \"11.0.1\"' >&2", "Java 17 or newer"),
            ("java", "echo 'Unable to locate a Java Runtime.' >&2; exit 1", "Java 17 or newer"),
            ("maestro", "echo 2.7.0", f"Maestro {MAESTRO_PIN} (found 2.7.0)"),
            ("docker", "exit 1", "a running Docker"),
            ("xcrun", "echo '== Runtimes =='", "an iOS Simulator runtime"),
        ):
            with self.subTest(command=command, body=body):
                kept = (self.tools / command).read_text()
                self.tool(command, body)
                self.assertIn(f"qa: missing {item}", self.run_script("ios-setup.sh").stderr)
                self.assertEqual(self.run_script("ios-setup.sh").returncode, 1)
                (self.tools / command).write_text(kept)

    def test_missing_xcode_also_names_a_macos_that_cannot_run_it(self):
        self.tool("xcodebuild", "exit 1")
        self.assert_only_missing("Xcode", "install Xcode from the App Store")
        for version, too_old in (("26.5", True), ("15.7.1", True), ("26.6", False), ("27", False)):
            with self.subTest(version=version):
                self.tool("sw_vers", f"echo {version}")
                stderr = self.run_script("ios-setup.sh").stderr
                self.assertEqual("qa: missing macOS 26.6" in stderr, too_old, stderr)

    def test_an_installed_xcode_26_needs_no_newer_macos(self):
        self.tool("sw_vers", "echo 26.2")
        self.assertEqual(self.run_script("ios-setup.sh").returncode, 0)

    def test_an_old_bash_is_named(self):
        script = self.scripts / "ios-setup.sh"
        script.write_text(
            script.read_text().replace("minimum_bash_major=5", "minimum_bash_major=99")
        )
        self.assert_only_missing("bash 99", "brew install bash")

    def test_low_disk_space_is_named(self):
        self.free_gib(3)
        self.assert_only_missing("free disk space", "delete unused files")

    def test_every_missing_item_shows_in_one_run(self):
        for command in ("pod", "maestro", "java", "docker", "brew"):
            (self.tools / command).unlink()
        self.free_gib(1)
        result = self.run_script("ios-setup.sh")
        self.assertEqual(result.returncode, 1)
        for item in ("CocoaPods", "Maestro", "Java", "Docker", "free disk space", "Homebrew"):
            self.assertIn(f"qa: missing {item}", result.stderr)

    def test_a_mobile_only_product_needs_no_rust_or_docker(self):
        self.template("ios-setup.sh", backend=False)
        for command in ("cargo", "docker"):
            (self.tools / command).unlink()
        self.assertEqual(self.run_script("ios-setup.sh").returncode, 0)

    def test_linux_is_refused(self):
        self.tool("uname", "echo Linux")
        result = self.run_script("ios-setup.sh")
        self.assertEqual(result.returncode, 1)
        self.assertIn("iOS Simulator requires macOS and Xcode", result.stderr)


class InstallMaestroTests(IosQaTests):
    def test_a_download_with_another_checksum_is_not_installed(self):
        self.template("install-maestro.sh")
        (self.tools / "mktemp").symlink_to(shutil.which("mktemp"))
        self.tool("curl", 'while [[ "$1" != --output ]]; do shift; done; echo tampered > "$2"')
        self.tool("shasum", 'sha256sum "$3"')
        (self.tools / "sha256sum").symlink_to(shutil.which("sha256sum"))
        kept = self.root / ".maestro/bin/maestro"
        kept.parent.mkdir(parents=True)
        kept.touch()
        result = self.run_script("install-maestro.sh")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("qa: maestro.zip has sha256 ", result.stderr)
        self.assertTrue(kept.is_file())


class IosSimulatorTests(IosQaTests):
    def prepare(self, *runtimes):
        self.template("ios-simulator.sh")
        (self.root / "runtimes.json").write_text(json.dumps({"runtimes": runtimes}))
        self.tool(
            "xcrun",
            f"""echo "$*" >> "$EVENTS"
case "$*" in
  *'list devices'*) echo '{{"devices": {{}}}}' ;;
  *'list runtimes'*) cat {self.root}/runtimes.json ;;
  *'simctl create'*) echo NEW-UDID ;;
esac""",
        )
        return self.run_script("ios-simulator.sh", "prepare")

    def created(self):
        lines = self.events.read_text().splitlines()
        return [line for line in lines if line.startswith("simctl create")]

    def test_the_device_is_a_phone_that_the_chosen_runtime_supports(self):
        result = self.prepare(
            runtime("27.0", "iPhone 16", "iPhone 17", "iPhone Air"),
            runtime("27.2", "iPhone 17 Pro", "iPad mini (A20 Pro)", "iPhone 17", "iPhone Duo"),
            runtime("27.10", "iPhone Duo"),
            runtime("28.0", "Apple Vision Pro", system="xrOS"),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.created(),
            [
                "simctl create test-qa com.apple.CoreSimulator.SimDeviceType.iPhone-17"
                " com.apple.CoreSimulator.SimRuntime.iOS-27-2"
            ],
        )
        self.assertEqual((self.mobile / ".qa/ios-udid").read_text(), "NEW-UDID\n")

    def boot(self, window_app):
        developer_dir = self.root / "Xcode.app/Contents/Developer"
        developer_dir.mkdir(parents=True, exist_ok=True)
        (developer_dir / window_app).mkdir(parents=True)
        self.tool("xcode-select", f"echo {developer_dir}")
        self.tool("open", '[[ -d "$2" ]] && echo "open ${2##*/}" >> "$EVENTS"')
        self.prepare(runtime("27.2", "iPhone 17"))
        return self.run_script("ios-simulator.sh", "boot")

    def test_boot_opens_the_window_of_the_selected_xcode(self):
        for app in ("../Applications/DeviceHub.app", "Applications/Simulator.app"):
            with self.subTest(app=app):
                result = self.boot(app)
                self.assertEqual(result.returncode, 0, result.stderr)
                opened = self.events.read_text().splitlines()[-1]
                self.assertEqual(opened, f"open {app.rsplit('/', 1)[-1]}")

    def test_boot_succeeds_on_a_mac_that_shows_no_window(self):
        result = self.boot("unrelated")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("without a window", result.stderr)

    def test_no_runtime_fails_with_the_command_that_installs_one(self):
        result = self.prepare()
        self.assertEqual(result.returncode, 1)
        self.assertIn("xcodebuild -downloadPlatform iOS", result.stderr)
        self.assertEqual(self.created(), [])


class IosCrashTests(IosQaTests):
    def setUp(self):
        super().setUp()
        self.environment["PATH"] = f"{self.tools}:{os.environ['PATH']}"
        for name in (
            "run-maestro.sh",
            "ios-app-crashes.py",
            "maestro-left-out.py",
            "maestro-tags.py",
            "maestro-waits.py",
        ):
            self.template(name, backend=True)
        flow = self.mobile / ".maestro/smoke.yaml"
        flow.parent.mkdir()
        flow.write_text("appId: ${APP_ID}\n---\n- launchApp\n")
        state = self.mobile / ".qa"
        state.mkdir()
        (state / "ios-udid").write_text("QA-UDID\n")
        self.reports = self.root / "Library/Logs/DiagnosticReports"
        self.reports.mkdir(parents=True)
        self.environment["BAUKIT_QA_IOS_CRASH_REPORT_SECONDS"] = "0"
        self.environment["BAUKIT_QA_POLL_SECONDS"] = "0"

    def run_flows(self, *, bundle="dev.baukit.test", udid="QA-UDID", maestro_status=0):
        header = json.dumps({"app_name": "test", "bug_type": "309", "bundleID": bundle})
        body = json.dumps({"procPath": f"/CoreSimulator/Devices/{udid}/data/test.app/test"})
        (self.root / "crash").write_text(f"{header}\n{body}\n")
        self.tool("maestro", f'cp "$HOME/crash" "{self.reports}/during.ips"; exit {maestro_status}')
        return self.run_script("run-maestro.sh", "ios")

    def test_a_crash_of_the_app_fails_a_run_whose_flows_passed(self):
        result = self.run_flows()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("qa: dev.baukit.test crashed during the run", result.stderr)
        self.assertTrue((self.mobile / "maestro-debug-ios/during.ips").is_file())

    def test_a_crash_of_another_app_or_simulator_does_not_fail_the_run(self):
        for report in ({"bundle": "dev.baukit.other"}, {"udid": "OTHER-UDID"}):
            with self.subTest(report=report):
                result = self.run_flows(**report)
                self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_report_from_an_earlier_run_does_not_fail_this_one(self):
        self.run_flows()
        (self.reports / "during.ips").rename(self.reports / "earlier.ips")
        os.utime(self.reports / "earlier.ips", (0, 0))
        result = self.run_flows(bundle="dev.baukit.other")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_failed_flow_keeps_its_status(self):
        self.assertEqual(self.run_flows(maestro_status=7).returncode, 7)

    def driver_seconds(self, **environment):
        limit = self.root / "driver-limit"
        self.tool("maestro", f'echo "${{MAESTRO_DRIVER_STARTUP_TIMEOUT:-120000}}" > "{limit}"')
        self.environment |= environment
        result = self.run_script("run-maestro.sh", "ios")
        self.assertEqual(result.returncode, 0, result.stderr)
        return int(limit.read_text()) / 1000

    def test_a_slow_driver_may_start_until_shortly_before_the_run_counts_as_stalled(self):
        slowest_start_on_a_hosted_mac = 133
        self.assertGreater(self.driver_seconds(), slowest_start_on_a_hosted_mac)
        for stall in (300, 900):
            with self.subTest(stall=stall):
                seconds = self.driver_seconds(BAUKIT_QA_MAESTRO_STALL_SECONDS=str(stall))
                self.assertLess(seconds, stall)
                self.assertGreater(seconds, stall * 0.8)

    def test_the_caller_can_set_the_time_for_the_driver(self):
        self.assertEqual(self.driver_seconds(MAESTRO_DRIVER_STARTUP_TIMEOUT="200000"), 200)


class IosEnvironmentTests(IosQaTests):
    def test_start_approves_the_deep_links_of_the_app_before_it_launches(self):
        self.template("ios-env.sh")
        for name in ("services.sh", "build-ios.sh", "ios-simulator.sh"):
            (self.scripts / name).touch()
        self.tool("xcrun", 'echo "$*" >> "$EVENTS"')
        app = self.root / "test.app"
        app.mkdir()
        url_types = [
            {"CFBundleURLSchemes": ["test", "dev.baukit.test"]},
            {"CFBundleURLName": "no schemes"},
        ]
        (app / "Info.plist").write_bytes(plistlib.dumps({"CFBundleURLTypes": url_types}))
        state = self.mobile / ".qa"
        state.mkdir()
        (state / "ios-udid").write_text("QA-UDID\n")
        (state / "ios-app").write_text(f"{app}\n")
        self.environment["BAUKIT_QA_IOS_BUNDLE_ID"] = "dev.baukit.test"

        result = self.run_script("ios-env.sh", "start")

        self.assertEqual(result.returncode, 0, result.stderr)
        approve = (
            "simctl spawn QA-UDID defaults write com.apple.launchservices.schemeapproval"
            " com.apple.CoreSimulator.CoreSimulatorBridge-->{} -string dev.baukit.test"
        )
        self.assertEqual(
            self.events.read_text().splitlines(),
            [
                f"simctl install QA-UDID {app}",
                approve.format("test"),
                approve.format("dev.baukit.test"),
                "simctl launch QA-UDID dev.baukit.test",
            ],
        )


class IosMakeTests(IosQaTests):
    def make_e2e(self, **bodies):
        shutil.copy(TEMPLATES / "Makefile", self.mobile / "Makefile")
        for name in ("ios-setup", "ios-simulator", "ios-env", "run-maestro"):
            body = bodies.get(name.replace("-", "_"), "")
            (self.scripts / f"{name}.sh").write_text(f'echo "{name} $*" >> "$EVENTS"\n{body}\n')
        return start_process(
            ["make", "-C", str(self.mobile), "e2e-ios"],
            env=self.environment,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    def test_the_target_fails_with_a_failed_run_and_still_cleans_up(self):
        for name, bodies in (
            ("flows", {"run_maestro": "exit 1"}),
            ("start", {"ios_env": '[[ "$1" == stop ]]'}),
            ("cleanup", {"ios_env": '[[ "$1" != stop ]]'}),
        ):
            with self.subTest(failing=name):
                self.events.write_text("")
                with self.make_e2e(**bodies) as process:
                    self.assertNotEqual(process.wait(MAKE_TIMEOUT_SECONDS), 0)
                self.assertEqual(self.events.read_text().splitlines()[-1], "ios-env stop")

    def test_the_target_passes_when_every_step_passes(self):
        with self.make_e2e() as process:
            self.assertEqual(process.wait(MAKE_TIMEOUT_SECONDS), 0)

    def test_a_terminated_run_skips_the_flows_and_fails(self):
        terminate_recipe_shell = 'read -r _ _ _ shell _ < "/proc/$PPID/stat"; kill -TERM "$shell"'
        body = f'[[ "$1" == stop ]] || {{ {terminate_recipe_shell}; }}'
        with self.make_e2e(ios_env=body) as process:
            self.assertNotEqual(process.wait(MAKE_TIMEOUT_SECONDS), 0)
        events = self.events.read_text().splitlines()
        self.assertEqual(events[-2:], ["ios-env start", "ios-env stop"])


if __name__ == "__main__":
    unittest.main()
