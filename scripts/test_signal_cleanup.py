"""A stop signal at any command leaves nothing of what a script started.

The shell traces each command and the trace prompt runs `signal_at`, which sends the signal to the
process group at the commands the test names. So a signal arrives at a known command, on a loaded
host too, and like the gate's stop it also ends the program the shell waits for.

At a few commands bash cannot parse its trap while it expands the prompt and reports a missing
parenthesis. That comes from the trace alone, so such a run counts as one without a signal.
"""

from __future__ import annotations

import contextlib
import json
import os
import re
import shutil
import signal
import subprocess
import tempfile
import textwrap
import time
import unittest
from collections.abc import Callable, Iterator
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, replace
from pathlib import Path

import yaml
from process_runner import run_process, start_process
from test_rust_tests import FAKE_CARGO, PACKAGES, pinned_nextest

ROOT = Path(__file__).resolve().parents[1]
RUN_SECONDS = 60
PROCESS_END_SECONDS = 5
PARALLEL_RUNS = 4
EXIT_ONLY_TRAP = re.compile(
    r"\btrap\s+(['\"])\s*exit\s+\d+\s*;?\s*\1\s+[A-Z ]*\b(?:INT|TERM|HUP)\b"
)
BACKGROUND_SUBSHELL = re.compile(r"^( *)\($.*?^\1\) &$", re.MULTILINE | re.DOTALL)
TRAP_CUT_OFF_BY_THE_PROMPT = re.compile(r"trap: line \d+: unexpected EOF while looking for")
EMULATOR_SCRIPTS = {
    "templates/mobile/mobile/Makefile",
    "templates/mobile/mobile/scripts/qa/android-broker.sh",
    "templates/mobile/mobile/scripts/qa/run-maestro.sh",
}

SIGNAL_AT = """#!/bin/sh
trap '' INT TERM HUP
cd "$FAKE_STATE"
left=nothing
for thing in left-*; do [ ! -e "$thing" ] || left=something; done
echo "${1:-fake} $left" >> commands
number=$(wc -l < commands)
for at in $STOP_AT; do
  if [ "$number" -ge "$at" ] && mkdir "sent-$at" 2> /dev/null; then
    kill "-$STOP_SIGNAL" "-$(cat group)" || rmdir "sent-$at"
  fi
done
"""
FAKE_DOCKER = """#!/bin/sh
signal_at
cd "$FAKE_STATE"
project= name= previous=
for argument in "$@"; do
  case $previous in
    -p | --project-name) project=$argument ;;
    --name) name=$argument ;;
  esac
  previous=$argument
done
[ -z "$project$name" ] || echo "$project$name" >> names
case "$*" in
  "run --rm "*) echo "script-src 'self'" ;;
  run\\ *)
    echo $$ >> processes
    [ "$STOP_SIGNAL" != INT ] || sleep 0.5
    touch "left-container-${name:=unnamed}"
    signal_at
    echo "$name" ;;
  rm\\ *) for container in "$@"; do /bin/rm -f "left-container-$container"; done ;;
  "image rm "*) /bin/rm -f left-image ;;
  buildx\\ *) exit 1 ;;
  build\\ *) touch left-image ;;
  port\\ *) echo 127.0.0.1:1 ;;
  compose\\ *" up "*) touch "left-project-$project" ;;
  compose\\ *" down "*) /bin/rm -f "left-project-$project" ;;
  exec\\ *"DROP DATABASE"*) /bin/rm -f left-database ;;
  exec\\ *psql*) cat > /dev/null; touch left-database ;;
  compose\\ * | logs\\ *) exit 1 ;;
esac
signal_at
"""
FAKE_RM = """#!/bin/sh
signal_at
exec /bin/rm "$@"
"""
FAKE_WAITED_FOR = """#!/bin/sh
echo $$ >> "$FAKE_STATE/processes"
[ -n "$HANGS_UNTIL" ] || exit 1
while [ "$(wc -l < "$FAKE_STATE/commands")" -lt "$HANGS_UNTIL" ]; do
  signal_at
  sleep 0.02
done
exec sleep 600
"""
IN_ITS_OWN_GROUP = ["sh", "-c", 'echo $$ > "$FAKE_STATE/group"; exec "$@"', "sh"]
FAKE_XCRUN = """#!/bin/sh
signal_at
case "$2" in
  create) touch "$FAKE_STATE/left-simulator"; echo simulator ;;
  boot) exit 1 ;;
  delete) /bin/rm -f "$FAKE_STATE/left-simulator" ;;
esac
signal_at
"""
FAKE_KUBECTL = """#!/bin/sh
signal_at
case "$*" in
  *"get cluster"*) echo 10Gi ;;
  *"get backup"*) echo completed ;;
  apply\\ *)
    ! grep -q '^kind: Cluster' || touch "$FAKE_STATE/left-restore-cluster"
    signal_at ;;
  *" wait "*) exit 1 ;;
  *"delete cluster"*) /bin/rm -f "$FAKE_STATE/left-restore-cluster" ;;
  *port-forward*) exec waited-for ;;
esac
"""
FAKE_MAKE = """#!/bin/sh
signal_at
case "$*" in
  *-down) /bin/rm -f "$FAKE_STATE/left-emulator" ;;
  *-live) exit 1 ;;
  *) touch "$FAKE_STATE/left-emulator" ;;
esac
signal_at
"""


def program(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(0o755)


class Sandbox:
    """A copy of a script with the files it reads, and fakes of the programs it starts."""

    def __init__(self, directory: Path) -> None:
        self.root = directory / "repository"
        self.programs = directory / "bin"
        self.state = directory / "state"
        self.temporary = directory / "tmp"
        for path in (self.root, self.programs, self.state, self.temporary):
            path.mkdir()
        self.fake("signal_at", SIGNAL_AT)
        self.fake("docker", FAKE_DOCKER)
        self.fake("rm", FAKE_RM)
        self.fake("waited-for", FAKE_WAITED_FOR)
        self.environment = {
            **{name: value for name, value in os.environ.items() if "BAUKIT" not in name},
            "PATH": f"{self.programs}{os.pathsep}{os.environ['PATH']}",
            "HOME": str(directory),
            "TMPDIR": str(self.temporary),
            "FAKE_STATE": str(self.state),
            "PS4": "@$(signal_at trace)",
            "PYTHONDONTWRITEBYTECODE": "1",
        }

    def fake(self, name: str, text: str) -> None:
        program(self.programs / name, text)

    def copy(self, *names: str) -> None:
        for name in names:
            target = self.root / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / name, target)

    def render(self, name: str, target: str, values: dict[str, str]) -> None:
        text = (ROOT / name).read_text()
        for expression, value in values.items():
            text = text.replace(f"{{{{ {expression} }}}}", value)
        program(self.root / target, re.sub(r"\{%.*?%\}", "", text))

    def left(self) -> list[str]:
        """What the script did not remove, once the processes it stopped had time to end."""
        gives_up = time.monotonic() + PROCESS_END_SECONDS
        while (running := self.running()) and time.monotonic() < gives_up:
            time.sleep(0.02)
        for pid in running:
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
        things = [path.name for path in self.state.glob("left-*")]
        files = [f"temporary file {path.name}" for path in self.temporary.iterdir()]
        return things + files + [f"process {pid}" for pid in running]

    def running(self) -> list[int]:
        path = self.state / "processes"
        pids = map(int, path.read_text().split()) if path.exists() else ()
        return [pid for pid in pids if is_running(pid)]


def is_running(pid: int) -> bool:
    try:
        return Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()[0] != "Z"
    except (FileNotFoundError, ProcessLookupError):
        return False


def rust_tests(sandbox: Sandbox) -> list[str]:
    helpers = ("nextest-postgres", "nextest-redis", "nextest-keycloak", "insta-snapshots")
    sandbox.copy("mise.toml", "scripts/rust-test-features.py", "scripts/gate-count.sh")
    sandbox.copy("scripts/rust-tests.sh", *(f"scripts/{name}.sh" for name in helpers))
    sandbox.fake("cargo", FAKE_CARGO)
    sandbox.fake("curl", "#!/bin/sh\n")
    sandbox.environment |= {
        "FAKE_LOG": str(sandbox.root / "log"),
        "FAKE_TARGET": str(sandbox.root / "target"),
        "FAKE_PACKAGES": json.dumps(PACKAGES),
        "FAKE_NEXTEST_VERSION": pinned_nextest(),
    }
    return ["sh", "scripts/rust-tests.sh", "--package", "baukit-auth"]


def cli_tests(sandbox: Sandbox) -> list[str]:
    rust_tests(sandbox)
    sandbox.copy("scripts/cli-tests.sh")
    return ["sh", "scripts/cli-tests.sh"]


def shared_postgres(sandbox: Sandbox) -> list[str]:
    sandbox.copy("scripts/shared-postgres.sh", "scripts/nextest-postgres.sh")
    return ["sh", "scripts/shared-postgres.sh", "one"]


FRONTEND = '"web" if context.web else "mobile"'


def quality_gate(sandbox: Sandbox) -> list[str]:
    script = "scripts/quality-gate.sh"
    names = {"context.app_name": "product", FRONTEND: "web"}
    sandbox.render(f"templates/common/__strict__/{script}", script, names)
    program(sandbox.root / "baukit.toml", '[quality]\nprofile = "strict"\n')
    program(sandbox.root / "web/package.json", '{"packageManager": "pnpm@1.0.0"}')
    program(sandbox.root / "compose.yaml", "services:\n  postgres:\n    image: postgres:18\n")
    return ["sh", script, "--test-postgres"]


def generated_fixture_gate(sandbox: Sandbox) -> list[str]:
    helpers = ("generated-fixture-gate", "fixture-cargo", "fixture-branches", "nextest-postgres")
    sandbox.copy("rust/Cargo.lock", *(f"scripts/{name}.sh" for name in helpers))
    program(sandbox.root / "cli/target/debug/baukit", "#!/bin/sh\n")
    sandbox.environment |= {"BAUKIT_CLI_BUILT": "1", "BAUKIT_FIXTURE_ONLY_IMAGE": "1"}
    return ["bash", "scripts/generated-fixture-gate.sh", "backend"]


def keycloak_browser(sandbox: Sandbox) -> list[str]:
    sandbox.copy("scripts/keycloak-browser.sh")
    (sandbox.root / "typescript/packages/auth-node/node_modules/@playwright/test").mkdir(
        parents=True
    )
    program(
        sandbox.root / "cli/target/debug/baukit",
        """#!/bin/sh
product=.generated-fixture/keycloak-browser/keycloak-theme-fixture
mkdir -p "$product/scripts"
cat > "$product/scripts/test-keycloak-theme-patches.sh" <<'THEME'
cat > "$KEYCLOAK_KEEP_26_8_2_INFO" <<INFO
KEYCLOAK_26_8_2_URL=http://127.0.0.1:1
KEYCLOAK_26_8_2_PROJECT=kept
KEYCLOAK_26_8_2_IMAGE=keycloak
KEYCLOAK_26_8_2_COMPOSE=$KEYCLOAK_KEEP_26_8_2_INFO.compose.yaml
INFO
docker compose -p kept up --wait
THEME
""",
    )
    sandbox.fake("node", "#!/bin/sh\n")
    sandbox.environment |= {"BAUKIT_CLI_BUILT": "1", "BAUKIT_TYPESCRIPT_BUILT": "1"}
    return ["bash", "scripts/keycloak-browser.sh"]


def keycloak_theme(sandbox: Sandbox) -> list[str]:
    script = "scripts/test-keycloak-theme-patches.sh"
    names = {"context.app_name": "product", "context.login_theme": "product"}
    sandbox.render(f"templates/backend/__auth__/{script}", script, names)
    sandbox.environment |= {
        "KEYCLOAK_ADMIN_USERNAME": "admin",
        "KEYCLOAK_ADMIN_PASSWORD": "admin",
        "KEYCLOAK_TEST_USERNAME": "test",
        "KEYCLOAK_TEST_PASSWORD": "test",
    }
    return ["sh", script]


def schemathesis(sandbox: Sandbox) -> list[str]:
    sandbox.copy("scripts/schemathesis-nightly.sh")
    sandbox.fake("cargo", "#!/bin/sh\n")
    program(sandbox.root / "cli/target/debug/baukit", "#!/bin/sh\n")
    return ["sh", "scripts/schemathesis-nightly.sh"]


def ts_browser(sandbox: Sandbox) -> list[str]:
    sandbox.copy("scripts/ts-browser.sh")
    program(sandbox.root / "scripts/with-loopback-network.sh", '#!/bin/sh\nexec "$@"\n')
    sandbox.fake("node", "#!/bin/sh\n")
    sandbox.fake("corepack", FAKE_WAITED_FOR)
    return ["bash", "scripts/ts-browser.sh", "csp"]


def expo_ios(sandbox: Sandbox) -> list[str]:
    sandbox.copy("scripts/expo-ios-conformance.sh", "scripts/expo-conformance.sh")
    sandbox.fake("uname", "#!/bin/sh\necho Darwin\n")
    sandbox.fake("xcrun", FAKE_XCRUN)
    sandbox.environment["BAUKIT_IOS_PREBUILT_APP"] = str(sandbox.root / "app")
    program(sandbox.root / "app/Info.plist", "")
    program(
        sandbox.root / "run-ios.sh",
        """set -euo pipefail
source scripts/expo-ios-conformance.sh
mkdir -p examples/app
expo_ios_init "$PWD/examples/app" app
expo_ios_start_simulator
""",
    )
    return ["bash", "run-ios.sh"]


def deploy_tools(sandbox: Sandbox, *names: str) -> None:
    sandbox.copy("deploy/lib/tools.sh", "deploy/lib/chart-pull.sh")
    pins = "".join(f'[tools.{name}]\nversion = "1"\n' for name in names)
    program(sandbox.root / "deploy/tools.toml", pins)
    for name in names:
        program(sandbox.root / ".tools/markers" / name, "1 linux")
        program(sandbox.root / ".tools/bin" / name, FAKE_WAITED_FOR)


def platform_validate(sandbox: Sandbox) -> list[str]:
    sandbox.copy("deploy/platform/validate.sh")
    deploy_tools(sandbox, "kustomize", "kubeconform", "helm", "flux", "kyverno")
    return ["bash", "deploy/platform/validate.sh"]


def observability_rules(sandbox: Sandbox) -> list[str]:
    sandbox.copy("deploy/observability/lint/check-rules.sh")
    deploy_tools(sandbox, "promtool", "pint")
    program(sandbox.root / "pack/alerts/a.yml", "")
    program(sandbox.root / "pack/tests/a.test.yml", "rule_files: [../alerts/a.yml]\n")
    return ["bash", "deploy/observability/lint/check-rules.sh", "pack"]


def observe_forward(sandbox: Sandbox) -> list[str]:
    sandbox.copy("deploy/platform/observe-forward.sh", "deploy/platform/runtime-identity.sh")
    deploy_tools(sandbox, "kubectl")
    program(sandbox.root / ".tools/bin/kubectl", FAKE_KUBECTL)
    sandbox.environment["BAUKIT_OBSERVE_STATE_DIR"] = str(sandbox.temporary)
    return ["bash", "deploy/platform/observe-forward.sh", "--free-ports"]


def restore_test(sandbox: Sandbox) -> list[str]:
    documents = yaml.safe_load_all(
        (ROOT / "deploy/platform/postgres-cluster/restore-test.yaml").read_text()
    )
    job = next(document for document in documents if document["kind"] == "CronJob")
    pod = job["spec"]["jobTemplate"]["spec"]["template"]["spec"]
    container = pod["containers"][0]
    sandbox.fake("kubectl", FAKE_KUBECTL)
    program(sandbox.root / "restore.sh", "set -e\n" + textwrap.dedent(container["args"][0]))
    program(sandbox.root / "sentinel", "token")
    sandbox.environment |= {
        item["name"]: item.get("value", item["name"].lower()) for item in container["env"]
    }
    sandbox.environment |= {
        "WORK_DIR": str(sandbox.root),
        "SENTINEL_FILE": str(sandbox.root / "sentinel"),
        "RESTORE_VOLUME_ON_NODE_DISK": "false",
    }
    return ["sh", "restore.sh"]


def backend_image_smoke(sandbox: Sandbox) -> list[str]:
    script = "scripts/backend-image-smoke.sh"
    names = {"context.app_name": "product", "context.app_env": "PRODUCT"}
    sandbox.render(f"templates/backend/{script}", script, names)
    sandbox.copy("scripts/nextest-postgres.sh")
    program(sandbox.root / "baukit.toml", "")
    program(sandbox.root / "compose.yaml", "    image: redis:8\n")
    program(sandbox.root / "scripts/docker.sh", 'touch "$FAKE_STATE/built"\n')
    stages = "".join(
        f'FROM scratch AS {name}\nENTRYPOINT ["/app/{name}"]\n' for name in ("migrate", "api")
    )
    program(sandbox.root / "backend/Dockerfile", stages)
    return ["sh", script, "postgres"]


def web_image_smoke(sandbox: Sandbox) -> list[str]:
    shutil.copytree(ROOT / "templates/web/web/scripts", sandbox.root / "web/scripts")
    for name in ("package.json", "Dockerfile"):
        program(sandbox.root / "web" / name, "")
    spec = "API_URL url required apiUrl\n"
    program(sandbox.root / "web/nginx/runtime-values.conf", spec)
    return ["sh", "web/scripts/image-smoke.sh"]


def end_to_end_recipe(platform: str) -> Callable[[Sandbox], list[str]]:
    def recipe(sandbox: Sandbox) -> list[str]:
        text = (ROOT / "templates/backend/Makefile").read_text()
        rule = re.search(rf"^e2e-{platform}:\n(?:\t.*\n)+", text, re.MULTILINE)
        assert rule
        program(sandbox.root / "Makefile", ".SHELLFLAGS = -xc\n" + rule[0])
        sandbox.fake("fake-make", FAKE_MAKE)
        return ["make", "MAKE=fake-make", f"e2e-{platform}"]

    return recipe


SCRIPTS: dict[str, Callable[[Sandbox], list[str]]] = {
    "rust-tests.sh": rust_tests,
    "cli-tests.sh": cli_tests,
    "shared-postgres.sh": shared_postgres,
    "quality-gate.sh": quality_gate,
    "generated-fixture-gate.sh": generated_fixture_gate,
    "keycloak-browser.sh": keycloak_browser,
    "schemathesis-nightly.sh": schemathesis,
    "ts-browser.sh": ts_browser,
    "expo-ios-conformance.sh": expo_ios,
    "validate.sh": platform_validate,
    "check-rules.sh": observability_rules,
    "observe-forward.sh": observe_forward,
    "restore-test.yaml": restore_test,
    "backend-image-smoke.sh": backend_image_smoke,
    "image-smoke.sh": web_image_smoke,
    "test-keycloak-theme-patches.sh": keycloak_theme,
    "make e2e-android": end_to_end_recipe("android"),
    "make e2e-ios": end_to_end_recipe("ios"),
}

NAMES_OF_THEIR_OWN = (
    "rust-tests.sh",
    "quality-gate.sh",
    "generated-fixture-gate.sh",
    "schemathesis-nightly.sh",
    "backend-image-smoke.sh",
    "image-smoke.sh",
    "test-keycloak-theme-patches.sh",
)
WAITING = ("ts-browser.sh", "check-rules.sh", "observe-forward.sh")


@dataclass(frozen=True)
class Stop:
    """A signal to the process group at each of these commands."""

    at: tuple[int, ...] = ()
    signal: str = "TERM"
    waiting: bool = False


@dataclass(frozen=True)
class Run:
    left: list[str]
    trace: list[str]
    commands: list[str]
    signals: int
    names: set[str]

    def after_the_traps(self) -> int:
        """The number of the first command that follows the last trap on a stop signal."""
        traced = [line for line in self.trace if line.startswith("@")]
        traps = [n for n, line in enumerate(traced) if re.search(r"trap .*\bTERM\b", line)]
        first_exit = next(n for n in traps if re.search(r"exit|143", traced[n]))
        callers = [n for n, line in enumerate(self.commands) if line.startswith("trace")]
        return callers[first_exit] + 2

    def programs_until(self, last: int) -> list[int]:
        """The numbers of the fake programs from the last trap on, and `last`."""
        numbers = range(self.after_the_traps(), last)
        return [n for n in numbers if self.commands[n - 1].startswith("fake")] + [last]

    def first_with_something_left(self) -> int:
        start = self.after_the_traps()
        numbers = range(start, len(self.commands) + 1)
        return next((n for n in numbers if self.commands[n - 1].endswith("something")), start)


NO_STOP = Stop()


def run(name: str, stop: Stop = NO_STOP) -> Run:
    with tempfile.TemporaryDirectory() as directory:
        sandbox = Sandbox(Path(directory))
        command = SCRIPTS[name](sandbox)
        if command[0] != "make":
            command.insert(1, "-x")
        trace = sandbox.root / "trace"
        with (
            trace.open("w") as output,
            start_process(
                [*IN_ITS_OWN_GROUP, *command],
                cwd=sandbox.root,
                env={
                    **sandbox.environment,
                    "STOP_AT": " ".join(map(str, stop.at)),
                    "STOP_SIGNAL": stop.signal,
                    "HANGS_UNTIL": str(stop.at[0]) if stop.waiting else "",
                },
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=output,
                start_new_session=True,
            ) as process,
        ):
            try:
                process.wait(RUN_SECONDS)
            finally:
                left = sandbox.left()
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
        commands = (sandbox.state / "commands").read_text().splitlines()
        signals = len(list(sandbox.state.glob("sent-*")))
        output = trace.read_text(errors="replace")
        if left and TRAP_CUT_OFF_BY_THE_PROMPT.search(output):
            left, signals = [], 0
        names = sandbox.state / "names"
        named = set(names.read_text().split()) if names.exists() else set()
        return Run(left, output.splitlines(), commands, signals, named)


def stops(name: str) -> Iterator[Stop]:
    """One signal at each command once something can be left, and two at each cleanup command.

    SIGINT comes at the programs before that too: a background job ignores it, so a `docker run` can
    go on during the cleanup.
    """
    undisturbed = run(name)
    first = undisturbed.first_with_something_left()
    end = len(undisturbed.commands)
    yield from (Stop((number,), signal="INT") for number in undisturbed.programs_until(first))
    yield Stop((first,), signal="HUP")
    yield from (Stop((number,)) for number in range(first, end + 1))
    for start in [Stop((first,)), Stop((end + 1,), waiting=True)][: 1 + (name in WAITING)]:
        cleaned_up = len(run(name, start).commands)
        for second in range(start.at[0] + 1, cleaned_up + 1):
            yield replace(start, at=(*start.at, second))


class SignalCleanupTest(unittest.TestCase):
    def test_a_signal_at_any_command_leaves_nothing(self) -> None:
        self.addCleanup(signal.signal, signal.SIGHUP, signal.signal(signal.SIGHUP, signal.SIG_DFL))
        with ThreadPoolExecutor(PARALLEL_RUNS) as pool:
            for name in SCRIPTS:
                with self.subTest(name):
                    chosen = list(stops(name))
                    ends = list(pool.map(lambda stop, name=name: run(name, stop), chosen))
                    leaks = {
                        stop: end.left for stop, end in zip(chosen, ends, strict=True) if end.left
                    }
                    self.assertEqual(leaks, {})
                    unstopped = sum(not end.signals for end in ends)
                    self.assertLess(unstopped, len(ends) / 5, "the signals do not arrive")

    def test_a_container_or_project_name_has_a_random_part(self) -> None:
        for name in NAMES_OF_THEIR_OWN:
            with self.subTest(name):
                names = run(name).names
                self.assertTrue(names)
                for chosen in names:
                    self.assertRegex(chosen, r"-\d+-[0-9a-f]{8}(-|$)")

    def test_no_script_loses_its_cleanup_to_a_signal_trap_that_only_exits(self) -> None:
        listed = run_process(
            ["git", "ls-files", "-z"], cwd=ROOT, check=True, capture_output=True, text=True
        )
        found = {
            name
            for name in listed.stdout.split("\0")
            if (name.endswith((".sh", ".yaml", ".yml")) or Path(name).name.startswith("Makefile"))
            and EXIT_ONLY_TRAP.search(BACKGROUND_SUBSHELL.sub("", (ROOT / name).read_text()))
        }
        self.assertEqual(found, EMULATOR_SCRIPTS)


if __name__ == "__main__":
    unittest.main()
