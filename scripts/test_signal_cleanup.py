"""Stop signals at the scripts of the gate steps, see signal_sandbox.py."""

from __future__ import annotations

import json
import unittest

from signal_sandbox import (
    FAKE_WAITED_FOR,
    Sandbox,
    Script,
    assert_cleaned_up,
    assert_names_of_its_own,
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


SCRIPTS: dict[str, Script] = {
    "rust-tests.sh": rust_tests,
    "cli-tests.sh": cli_tests,
    "shared-postgres.sh": shared_postgres,
    "generated-fixture-gate.sh": generated_fixture_gate,
    "keycloak-browser.sh": keycloak_browser,
    "schemathesis-nightly.sh": schemathesis,
    "ts-browser.sh": ts_browser,
    "expo-ios-conformance.sh": expo_ios,
}
NAMES_OF_THEIR_OWN = ("rust-tests.sh", "generated-fixture-gate.sh", "schemathesis-nightly.sh")


class SignalCleanupTest(unittest.TestCase):
    def test_a_signal_at_any_command_leaves_nothing(self) -> None:
        assert_cleaned_up(self, SCRIPTS, waiting=("ts-browser.sh",))

    def test_a_container_or_project_name_has_a_random_part(self) -> None:
        assert_names_of_its_own(self, {name: SCRIPTS[name] for name in NAMES_OF_THEIR_OWN})


if __name__ == "__main__":
    unittest.main()
