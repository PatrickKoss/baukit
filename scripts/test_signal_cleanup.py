"""Stop signals at the scripts of the gate steps, see signal_sandbox.py."""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from fork_stops import needs_a_preloaded_library
from process_runner import run_process
from signal_sandbox import (
    FAKE_WAITED_FOR,
    Sandbox,
    Script,
    assert_cleaned_up,
    assert_cleaned_up_at_each_fork,
    assert_names_of_its_own,
    deploy_tools,
    program,
)
from test_rust_tests import FAKE_CARGO, PACKAGES, pinned_nextest

FAKE_XCRUN = """#!/bin/sh
signal_at
case "$2" in
  create) touch "$FAKE_STATE/left-simulator"; echo simulator ;;
  boot) exit 1 ;;
  delete) /bin/rm -f "$FAKE_STATE/left-simulator" ;;
esac
signal_at
"""


FAKE_DATABASE = """import os, signal, sys
from pathlib import Path
left = Path(os.environ["FAKE_STATE"], "left-database")
stops = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)
def stop(number, _):
    for name in stops:
        signal.signal(name, signal.SIG_IGN)
    sys.exit(128 + number)
for name in stops:
    signal.signal(name, stop)
try:
    left.touch()
    print("postgres://url", flush=True)
    sys.stdin.read()
finally:
    left.unlink()
"""

FAKE_GIT_WORKTREE = """#!/bin/sh
signal_at
case "$1 ${2:-}" in
  "describe "*) echo v1.0.0 ;;
  "worktree add") touch "$FAKE_STATE/left-worktree"; mkdir "$4" ;;
  "worktree remove") /bin/rm -f "$FAKE_STATE/left-worktree" ;;
esac
signal_at
"""

FAKE_RENDER = """#!/bin/sh
signal_at
mkdir "$2"
signal_at
"""


NEVER_READY = 'case "$*" in *pg_isready* | *"redis-cli ping"*) exit 1 ;; esac\n'
FAKE_MKFIFO = '#!/bin/sh\nexec /usr/bin/mkfifo -m 0200 "$1"\n'
UNREADABLE_PIPE_SECONDS = 10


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


def migrations_old_binary(sandbox: Sandbox) -> list[str]:
    sandbox.copy("scripts/migrations-old-binary.sh")
    program(sandbox.root / "rust/migrations.toml", '[old_binary]\ntests = ["store:postgres"]\n')
    program(sandbox.root / "scripts/check-migrations.py", FAKE_DATABASE)
    sandbox.fake("git", FAKE_GIT_WORKTREE)
    sandbox.fake("cargo", "#!/bin/sh\nsignal_at\n")
    return ["sh", "scripts/migrations-old-binary.sh"]


def kyverno_policies(sandbox: Sandbox) -> list[str]:
    sandbox.copy("scripts/kyverno-policies.sh")
    deploy_tools(sandbox, "helm", "kyverno")
    program(sandbox.root / "deploy/platform/validate.sh", FAKE_RENDER)
    program(sandbox.root / "deploy/platform/lint/ci-policies/run_cluster_policies.py", "")
    return ["sh", "scripts/kyverno-policies.sh", "apply"]


def platform_images(sandbox: Sandbox) -> list[str]:
    sandbox.copy("scripts/platform-images.sh", "deploy/platform/registry-mirrors.sh")
    deploy_tools(sandbox, "kustomize", "kubeconform", "helm", "flux", "kyverno", "trivy")
    program(sandbox.root / "deploy/platform/validate.sh", FAKE_RENDER)
    program(sandbox.root / "deploy/platform/lint/platform_images.py", "")
    return ["bash", "scripts/platform-images.sh"]


SCRIPTS: dict[str, Script] = {
    "rust-tests.sh": rust_tests,
    "cli-tests.sh": cli_tests,
    "shared-postgres.sh": shared_postgres,
    "generated-fixture-gate.sh": generated_fixture_gate,
    "keycloak-browser.sh": keycloak_browser,
    "schemathesis-nightly.sh": schemathesis,
    "ts-browser.sh": ts_browser,
    "expo-ios-conformance.sh": expo_ios,
    "migrations-old-binary.sh": migrations_old_binary,
    "kyverno-policies.sh": kyverno_policies,
    "platform-images.sh": platform_images,
}


def rust_tests_that_wait_for_their_servers(sandbox: Sandbox) -> list[str]:
    command = rust_tests(sandbox)
    docker = sandbox.programs / "docker"
    first_line, rest = docker.read_text().split("\n", 1)
    docker.write_text(f"{first_line}\n{NEVER_READY}{rest}")
    return command


def web_headers(sandbox: Sandbox) -> list[str]:
    sandbox.copy("scripts/check-web-headers.sh")
    (sandbox.root / "web").mkdir()
    sandbox.fake("curl", "#!/bin/sh\nexit 1\n")
    sandbox.fake("node", "#!/bin/sh\nexec /bin/sleep 60\n")
    return ["sh", "scripts/check-web-headers.sh", "web"]


SCRIPTS_THAT_WAIT: dict[str, Script] = {
    "rust-tests.sh": rust_tests_that_wait_for_their_servers,
    "migrations-old-binary.sh": migrations_old_binary,
    "check-web-headers.sh": web_headers,
}
NAMES_OF_THEIR_OWN = ("rust-tests.sh", "generated-fixture-gate.sh", "schemathesis-nightly.sh")


class SignalCleanupTest(unittest.TestCase):
    def test_a_signal_at_any_command_leaves_nothing(self) -> None:
        assert_cleaned_up(self, SCRIPTS, waiting=("ts-browser.sh",))

    @needs_a_preloaded_library
    def test_a_signal_right_after_any_fork_leaves_nothing(self) -> None:
        assert_cleaned_up_at_each_fork(self, SCRIPTS_THAT_WAIT)

    def test_a_container_or_project_name_has_a_random_part(self) -> None:
        assert_names_of_its_own(self, {name: SCRIPTS[name] for name in NAMES_OF_THEIR_OWN})

    @unittest.skipIf(os.getuid() == 0, "root reads a pipe of every mode")
    def test_the_old_binary_run_ends_when_its_database_cannot_read_the_pipe(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            sandbox = Sandbox(Path(directory))
            command = migrations_old_binary(sandbox)
            sandbox.fake("mkfifo", FAKE_MKFIFO)
            result = run_process(
                command,
                cwd=sandbox.root,
                env=sandbox.environment,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=UNREADABLE_PIPE_SECONDS,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Permission denied", result.stderr)
            self.assertEqual(sandbox.left(), [])


if __name__ == "__main__":
    unittest.main()
