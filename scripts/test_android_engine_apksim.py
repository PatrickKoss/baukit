from __future__ import annotations

import contextlib
import json
import os
import re
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import unittest
from pathlib import Path

import test_android_qa as qa
from process_runner import run_process, start_process
from test_android_engine import MOBILE, REPOSITORY

QA = MOBILE / "scripts/qa"
ENGINE = QA / "android-engine-apksim.sh"
RELAY = QA / "android-apksim-relay.py"
WATCHDOG_SECONDS = 60
API_PORT = "18080"
KEYCLOAK_PORT = "18081"
FAKE_DOCKER = r"""
import json, os, sys, time
from pathlib import Path

world = Path(os.environ["DOCKER_WORLD"])
failure = os.environ.get("DOCKER_FAILURE", "")
action, *arguments = sys.argv[1:]
with (world / "calls").open("a") as calls:
    calls.write(json.dumps([action, *arguments]) + "\n")
if failure == action:
    sys.exit("docker: the daemon does not answer")


def values(name):
    return [arguments[index + 1] for index, word in enumerate(arguments) if word == name]


if action == "run" and values("--network")[0].startswith("container:"):
    name = values("--network")[0].removeprefix("container:")
    if not (world / "containers" / name).exists():
        sys.exit(f"docker: no container {name}")
    (world / "wifi").write_text(json.dumps(arguments))
    if failure == "wifi-hangs":
        (wifi,), (label,) = values("--name"), values("--label")
        created = {"label": label, "arguments": arguments}
        (world / "containers" / wifi).write_text(json.dumps(created))
        (world / "hangs").touch()
        time.sleep(600)
elif action == "run":
    (name,), (label,) = values("--name"), values("--label")
    container = world / "containers" / name
    if container.exists():
        sys.exit(f"docker: the name {name} is in use")
    container.write_text(json.dumps({"label": label, "arguments": arguments}))
    side = arguments[arguments.index("/qa/relay.py") + 1]
    folder = next(v.split(":")[0] for v in values("--volume") if v.endswith(":/qa/relay"))
    if failure == "hang":
        (world / "hangs").touch()
        time.sleep(600)
    if failure == f"{side}-dies":
        container.unlink()
    elif failure != "never-ready":
        Path(folder, f"{side}.ready").touch()
elif action == "ps":
    filters = dict(value.split("=", 1) for value in values("--filter"))
    for container in sorted((world / "containers").iterdir()):
        name_matches = filters.get("name", f"^{container.name}$") == f"^{container.name}$"
        if json.loads(container.read_text())["label"] == filters["label"] and name_matches:
            print(container.name)
elif action == "rm":
    for name in arguments:
        if not name.startswith("--"):
            (world / "containers" / name).unlink()
elif action == "info":
    print(os.environ.get("DOCKER_SECURITY", '["name=seccomp,profile=builtin"]'))
elif action == "image":
    sys.exit(1 if failure == "no-image" else 0)
elif action == "buildx":
    (world / "dockerfile").write_text(sys.stdin.read())
elif action == "exec" and arguments[-1] == "stop":
    (world / "stopped").touch()
elif action == "exec" and "/qa/flow.sh" in arguments:
    print("E/ReactNativeJS: noise of the app", file=sys.stderr)
    if failure == "flow-hangs":
        (world / "hangs").touch()
        time.sleep(600)
    if failure == "no-start":
        sys.exit("RuntimeError: Maestro instrumentation could not be initialized")
    if failure == "wrong-text":
        print("Assertion is false: \"Nowhere\" is visible")
        sys.exit(1)
    for value in values("--output"):
        Path(value).write_text("report")
    print("Flow passed")
elif action == "exec":
    print("I MainActivity: first frame")
    sys.exit(3 if failure == "no-frame" else 0)
"""


class Product:
    """A checkout with the QA scripts of the template and a stand-in for everything they start."""

    def __init__(self, root: Path, auth: bool = False):
        self.root = root
        self.scripts = root / "mobile/scripts/qa"
        self.state = root / "mobile/.qa"
        self.events = root / "events"
        self.apk = root / "mobile/android/app/build/outputs/apk/debug/app-debug.apk"
        self.scripts.mkdir(parents=True)
        source = qa.render(ENGINE.read_text(), backend=True, auth_enabled=auth)
        (self.scripts / ENGINE.name).write_text(source)
        for name in (
            "android.sh",
            "android-apksim-flow.sh",
            "android-apksim-image.sh",
            "android-apksim-wifi.sh",
            "android-app-log.py",
            "apksim.Dockerfile",
            "default-build-variant.py",
            "install-maestro.sh",
            RELAY.name,
        ):
            shutil.copyfile(QA / name, self.scripts / name)
        (self.scripts / "services.sh").write_text(f'echo "services $1" >>"{self.events}"\n')
        (self.scripts / "android-engine-google.sh").write_text(
            f'echo "google $1" >>"{self.events}"\n'
        )
        (self.scripts / "build-android.sh").write_text(
            f'echo build >>"{self.events}"\nmkdir -p "{self.apk.parent}"\necho app >"{self.apk}"\n'
        )
        (root / "mobile/package.json").write_text("{}")

    def google_calls(self) -> str:
        return self.events.read_text() if self.events.exists() else ""


class ApksimEngineTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.world = self.root / "docker"
        (self.world / "containers").mkdir(parents=True)
        tools = self.root / "bin"
        tools.mkdir()
        docker = tools / "docker"
        docker.write_text(f"#!{sys.executable}\n{FAKE_DOCKER}")
        docker.chmod(docker.stat().st_mode | stat.S_IXUSR)
        self.environment = {
            "PATH": f"{tools}:/usr/bin:/bin",
            "HOME": str(self.root),
            "DOCKER_WORLD": str(self.world),
            "BAUKIT_QA_ANDROID_ENGINE": "apksim",
        }
        self.product = Product(self.root / "product")

    def run_engine(self, *arguments, product=None, **environment):
        product = product or self.product
        return run_process(
            ["bash", str(product.scripts / "android.sh"), *arguments],
            env=self.environment | environment,
            capture_output=True,
            text=True,
            timeout=WATCHDOG_SECONDS,
            check=False,
        )

    def passes(self, *arguments, **options):
        result = self.run_engine(*arguments, **options)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result.stdout

    def containers(self):
        found = (self.world / "containers").iterdir()
        return {path.name: json.loads(path.read_text())["arguments"] for path in found}

    def docker_calls(self):
        calls = self.world / "calls"
        return calls.read_text().splitlines() if calls.exists() else []

    def device(self, product=None):
        return self.passes("serial", product=product).strip()

    def test_start_runs_the_app_beside_the_services_and_logs_prints_its_output(self):
        output = self.passes("start")
        self.assertIn("qa: Android engine apksim 0.110.0", output)
        self.assertEqual(self.product.events.read_text().splitlines(), ["services start", "build"])
        device = self.device()
        self.assertEqual(self.passes("logs", device), "I MainActivity: first frame\n")
        self.passes("stop")
        self.assertEqual(self.containers(), {})
        self.assertFalse((self.product.state / "apksim").exists())
        self.assertIn("google stop", self.product.events.read_text())

    def test_the_device_has_no_network_and_every_container_has_limits_and_no_secret(self):
        self.passes("boot", BAUKIT_QA_APKSIM_CGROUP_PARENT="tests.slice", CALLER_SETTING="hidden")
        device = self.device()
        containers = self.containers()
        self.assertEqual(set(containers), {device, f"{device}-relay"})
        for name, arguments in containers.items():
            with self.subTest(name):
                text = " ".join(arguments)
                self.assertIn("--network none" if name == device else "--network host", text)
                for option in ("--cpus", "--memory", "--memory-swap", "--pids-limit"):
                    self.assertIn(option, arguments)
                self.assertIn("--rm", arguments)
                self.assertIn("--cap-drop ALL --security-opt no-new-privileges", text)
                self.assertIn("--cgroup-parent tests.slice", text)
                self.assertEqual([a for a in arguments if a.startswith("HOME=")], ["HOME=/tmp"])
                self.assertEqual(arguments.count("--env"), 1)
                self.assertNotIn("hidden", text)
                self.assertNotIn("--publish", arguments)

    def test_the_containers_run_as_the_user_who_owns_the_checkout(self):
        caller = f"{os.getuid()}:{os.getgid()}"
        rootless = '["name=seccomp,profile=builtin","name=rootless","name=cgroupns"]'
        for security, user in (('["name=seccomp"]', caller), (rootless, "0:0")):
            with self.subTest(security):
                self.passes("boot", DOCKER_SECURITY=security)
                for arguments in self.containers().values():
                    self.assertEqual(arguments[arguments.index("--user") + 1], user)

    def test_only_a_container_that_ends_at_once_may_add_the_wifi_of_the_device(self):
        self.passes("boot", BAUKIT_QA_APKSIM_CGROUP_PARENT="tests.slice")
        wifi = " ".join(json.loads((self.world / "wifi").read_text()))
        self.assertIn(f"--network container:{self.device()} ", wifi)
        self.assertIn("--rm", wifi)
        self.assertIn("--cap-drop ALL --cap-add NET_ADMIN --security-opt no-new-privileges", wifi)
        self.assertIn("--cgroup-parent tests.slice", wifi)
        self.assertNotIn("--detach", wifi)
        self.assertNotIn("--volume", wifi)
        for arguments in self.containers().values():
            self.assertNotIn("--cap-add", arguments)

    def test_the_relay_passes_only_the_ports_of_the_test_services(self):
        (self.product.scripts / "local.sh").write_text("qa_reverse_ports=(4000)\n")
        with_sign_in = Product(self.root / "sign-in", auth=True)
        for product, ports in (
            (self.product, [API_PORT, "4000"]),
            (with_sign_in, [API_PORT, KEYCLOAK_PORT]),
        ):
            self.passes("boot", product=product)
            device = self.device(product)
            for name in (device, f"{device}-relay"):
                arguments = self.containers()[name]
                seconds = arguments.index("/qa/relay") + 1
                self.assertEqual(arguments[seconds + 1 :], ports)

    def test_a_killed_caller_leaves_containers_that_the_next_boot_or_stop_removes(self):
        for action, hang, count in (
            ("boot", "hang", 1),
            ("stop", "hang", 1),
            ("boot", "wifi-hangs", 3),
            ("stop", "wifi-hangs", 3),
        ):
            with self.subTest(action=action, hang=hang):
                process = start_process(
                    ["bash", str(self.product.scripts / "android.sh"), "boot"],
                    env=self.environment | {"DOCKER_FAILURE": hang},
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )
                deadline = time.monotonic() + WATCHDOG_SECONDS
                while not (self.world / "hangs").exists():
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.02)
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
                (self.world / "hangs").unlink()
                left = self.containers()
                self.assertEqual(len(left), count)
                self.passes(action)
                expected = 2 if action == "boot" else 0
                self.assertEqual(len(self.containers()), expected)
                self.passes("stop")

    def test_boot_removes_the_containers_of_a_checkout_whose_state_was_deleted(self):
        self.passes("boot")
        shutil.rmtree(self.product.state)
        self.passes("boot")
        self.assertEqual(len(self.containers()), 2)

    def test_a_boot_that_fails_leaves_no_container(self):
        for failure in ("device-dies", "host-dies", "run"):
            with self.subTest(failure):
                result = self.run_engine("boot", DOCKER_FAILURE=failure)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(self.containers(), {})

    def test_two_checkouts_do_not_stop_each_other(self):
        other = Product(self.root / "other")
        self.passes("boot")
        self.passes("boot", product=other)
        self.passes("stop")
        self.assertEqual(
            set(self.containers()), {self.device(other), f"{self.device(other)}-relay"}
        )

    def test_stop_without_a_run_does_not_call_docker(self):
        self.passes("stop")
        self.assertEqual(self.docker_calls(), [])

    def test_a_stop_that_fails_says_so_and_the_next_one_finishes_it(self):
        self.passes("boot")
        result = self.run_engine("stop", DOCKER_FAILURE="ps")
        self.assertEqual(result.returncode, 1)
        self.assertIn("could not remove the apksim containers", result.stderr)
        self.passes("stop")
        self.assertEqual(self.containers(), {})

    def test_an_app_without_a_first_frame_fails_with_its_log(self):
        self.passes("boot")
        result = self.run_engine("install", DOCKER_FAILURE="no-frame")
        self.assertEqual(result.returncode, 1)
        self.assertIn("I MainActivity: first frame", result.stderr)
        self.assertIn("the app drew no first frame on apksim 0.110.0", result.stderr)

    def test_install_without_a_build_needs_the_apk(self):
        self.passes("boot")
        result = self.run_engine("install", BAUKIT_QA_SKIP_BUILD="1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("app-debug.apk", result.stderr)
        self.assertFalse(self.product.events.exists())

    def test_install_and_serial_without_a_running_device_say_how_to_start_one(self):
        self.assertIn("apksim does not run", self.run_engine("install").stderr)
        self.passes("boot")
        for container in (self.world / "containers").iterdir():
            container.unlink()
        self.assertIn("are gone", self.run_engine("serial").stderr)

    def image(self, action, **environment):
        return run_process(
            ["bash", str(self.product.scripts / "android-apksim-image.sh"), action],
            env=self.environment | environment,
            capture_output=True,
            text=True,
            check=False,
        )

    def test_the_template_and_the_tool_list_pin_the_same_image(self):
        images = tomllib.loads((REPOSITORY / "deploy/tools.toml").read_text())["images"]
        self.assertEqual(self.image("base").stdout.strip(), images["apksim"])

    def test_the_image_is_built_from_the_pins_and_a_new_pin_gives_it_a_new_name(self):
        built = self.image("build")
        self.assertEqual(built.returncode, 0, built.stderr)
        name = built.stdout.strip()
        dockerfile = self.product.scripts / "apksim.Dockerfile"
        self.assertEqual((self.world / "dockerfile").read_text(), dockerfile.read_text())
        call = json.loads(self.docker_calls()[-1])
        self.assertEqual(call[call.index("--tag") + 1], name)
        self.assertRegex(" ".join(call), r"MAESTRO_SHA256=[0-9a-f]{64}\b")
        installer = self.product.scripts / "install-maestro.sh"
        for pins in (dockerfile, installer):
            text = pins.read_text()
            digit = re.search("[0-9a-f]{64}", text)[0]
            pins.write_text(text.replace(digit, "0" * 64))
            changed = self.image("name").stdout.strip()
            self.assertNotEqual(changed, name)
            name = changed

    def test_boot_without_the_image_names_the_build_command_and_starts_nothing(self):
        result = self.run_engine("boot", DOCKER_FAILURE="no-image")
        self.assertEqual(result.returncode, 1)
        self.assertIn("android-apksim-image.sh build", result.stderr)
        self.assertEqual(self.containers(), {})

    def test_the_device_sees_the_flows_and_the_results_but_not_the_checkout(self):
        mobile = self.product.root / "mobile"
        (mobile / ".maestro").mkdir()
        self.passes("boot")
        arguments = self.containers()[self.device()]
        volumes = [
            arguments[index + 1] for index, word in enumerate(arguments) if word == "--volume"
        ]
        self.assertIn(f"{mobile}/.maestro:{mobile}/.maestro:ro", volumes)
        writable = {volume.split(":")[0] for volume in volumes if not volume.endswith(":ro")}
        self.assertEqual(
            writable, {f"{mobile}/maestro-debug", f"{self.product.state}/apksim/relay"}
        )
        self.assertFalse({str(mobile), str(self.product.root)} & {v.split(":")[0] for v in volumes})

    def test_a_flow_keeps_the_log_of_the_app_apart_and_its_report_arrives(self):
        self.passes("boot")
        device = self.device()
        self.assertEqual(self.passes("devices").strip(), device)
        self.passes("open-log", device)
        report = self.root / "reports/junit.xml"
        command = ("maestro", device, "test", "--env", "A=b c", "--output", str(report))
        output = self.passes(*command, ".maestro/smoke.yaml")
        self.assertEqual(output, "Flow passed\n")
        self.assertEqual(report.read_text(), "report")
        call = json.loads(self.docker_calls()[-1])
        flow = call[call.index("/qa/flow.sh") + 1 :]
        self.assertEqual(flow[:4], ["run", ".maestro/smoke.yaml", "--env", "A=b c"])
        log = self.root / "log.txt"
        checked = self.run_engine("check-log", device, str(log), "app")
        self.assertEqual(checked.returncode, 1)
        self.assertIn("noise of the app", checked.stderr)

    def test_a_flow_that_fails_prints_its_error_and_never_moves_to_google(self):
        self.passes("boot")
        device = self.device()
        for failure, error in (
            ("no-start", "Maestro instrumentation could not be initialized"),
            ("wrong-text", 'Assertion is false: "Nowhere" is visible'),
        ):
            with self.subTest(failure):
                result = self.run_engine(
                    "maestro", device, "test", ".maestro/smoke.yaml", DOCKER_FAILURE=failure
                )
                self.assertEqual(result.returncode, 1)
                self.assertIn(error, result.stdout + result.stderr)
                self.assertNotIn("noise of the app", result.stdout + result.stderr)
        self.assertNotIn("google maestro", self.product.google_calls())

    def test_a_stopped_flow_is_stopped_inside_the_container(self):
        self.passes("boot")
        for sig in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
            with self.subTest(sig=sig.name):
                for marker in ("hangs", "stopped"):
                    (self.world / marker).unlink(missing_ok=True)
                previous_hup = signal.signal(signal.SIGHUP, signal.SIG_DFL)
                try:
                    process = start_process(
                        [
                            *(
                                "bash",
                                str(self.product.scripts / "android.sh"),
                                "maestro",
                                self.device(),
                            ),
                            *("test", ".maestro/smoke.yaml"),
                        ],
                        env=self.environment | {"DOCKER_FAILURE": "flow-hangs"},
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                        start_new_session=True,
                    )
                finally:
                    signal.signal(signal.SIGHUP, previous_hup)
                self.addCleanup(process.wait)
                self.addCleanup(process.kill)
                deadline = time.monotonic() + WATCHDOG_SECONDS
                while not (self.world / "hangs").exists():
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.02)
                os.killpg(process.pid, sig)
                self.assertEqual(process.wait(WATCHDOG_SECONDS), 128 + sig)
                self.assertTrue((self.world / "stopped").exists())


class FlowScriptTests(unittest.TestCase):
    """The script that runs in the container, with a stand-in for apksim."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        source = (QA / "android-apksim-flow.sh").read_text()
        (group_file,) = re.findall(r"^group_file=(.+)$", source, re.MULTILINE)
        self.script = self.root / "flow.sh"
        self.script.write_text(source.replace(group_file, str(self.root / "group")))

    def flow(self, action, apksim):
        tool = self.root / "apksim"
        tool.write_text(f"#!/usr/bin/env bash\n{apksim}\n")
        tool.chmod(0o755)
        return start_process(
            ["bash", str(self.script), action, *(["smoke.yaml"] if action == "run" else [])],
            env={"PATH": f"{self.root}:/usr/bin:/bin"},
            stdout=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )

    def test_a_run_passes_the_flow_on_and_ends_with_the_status_of_maestro(self):
        output, _ = (process := self.flow("run", 'echo "$*"; exit 4')).communicate()
        self.assertEqual((output, process.returncode), ("maestro /qa/app/app.apk smoke.yaml\n", 4))
        self.assertFalse((self.root / "group").exists())

    def test_stop_ends_the_run_with_its_children(self):
        run = self.flow("run", "sleep 600 & echo $!; wait")
        self.addCleanup(run.stdout.close)
        child = int(run.stdout.readline())
        stop = self.flow("stop", "exit 9")
        stop.communicate(timeout=WATCHDOG_SECONDS)
        self.assertEqual(stop.returncode, 0)
        self.assertNotEqual(run.wait(WATCHDOG_SECONDS), 0)
        with self.assertRaises(ProcessLookupError):
            os.kill(child, 0)


class RelayTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.folder = Path(temporary.name)

    def relay(self, side, port, seconds=WATCHDOG_SECONDS):
        process = start_process(
            [sys.executable, str(RELAY), side, str(self.folder), str(seconds), str(port)]
        )
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        deadline = time.monotonic() + WATCHDOG_SECONDS
        while not (self.folder / f"{side}.ready").exists():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.02)
        return process

    def free_port(self):
        with socket.create_server(("127.0.0.1", 0)) as server:
            return server.getsockname()[1]

    def test_a_request_reaches_the_service_and_its_answer_comes_back(self):
        service = socket.create_server(("127.0.0.1", 0))
        self.addCleanup(service.close)
        service_port, device_port = service.getsockname()[1], self.free_port()

        def answer():
            connection, _ = service.accept()
            with connection:
                request = b"".join(iter(lambda: connection.recv(4096), b""))
                connection.sendall(request[::-1])

        server = threading.Thread(target=answer, daemon=True)
        server.start()
        self.relay("host", service_port)
        (self.folder / f"{device_port}.sock").symlink_to(f"{service_port}.sock")
        self.relay("device", device_port)
        request = b"0123456789" * 50_000
        with socket.create_connection(
            ("127.0.0.1", device_port), timeout=WATCHDOG_SECONDS
        ) as client:
            sender = threading.Thread(
                target=lambda: (client.sendall(request), client.shutdown(socket.SHUT_WR))
            )
            sender.start()
            answered = b"".join(iter(lambda: client.recv(65536), b""))
            sender.join()
        self.assertEqual(answered, request[::-1])

    def test_a_service_that_is_down_ends_the_connection(self):
        port = self.free_port()
        self.relay("device", port)
        with (
            contextlib.suppress(ConnectionResetError),
            socket.create_connection(("127.0.0.1", port), timeout=WATCHDOG_SECONDS) as client,
        ):
            self.assertEqual(client.recv(1), b"")

    def test_the_relay_ends_on_its_own(self):
        process = self.relay("device", self.free_port(), seconds=2)
        self.assertEqual(process.wait(WATCHDOG_SECONDS), -signal.SIGALRM)


if __name__ == "__main__":
    unittest.main()
