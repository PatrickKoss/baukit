"""Stop signals at the scripts of a generated product, see signal_sandbox.py."""

from __future__ import annotations

import re
import shutil
import unittest

from fork_stops import needs_a_preloaded_library
from signal_sandbox import (
    ROOT,
    Sandbox,
    Script,
    assert_cleaned_up,
    assert_cleaned_up_at_each_fork,
    assert_names_of_its_own,
    program,
)

FAKE_MAKE = """#!/bin/sh
signal_at
case "$*" in
  *-down) /bin/rm -f "$FAKE_STATE/left-emulator" ;;
  *-live) exit 1 ;;
  *) touch "$FAKE_STATE/left-emulator" ;;
esac
signal_at
"""


FAKE_UNPACK = """#!/bin/sh
signal_at
mkdir -p "$4/${5%/*}"
touch "$4/$5"
"""

FRONTEND = '"web" if context.web else "mobile"'
INSTALL = '"web-install" if context.web else "mobile-install"'
INSTALLS = f'"web-install,mobile-install" if context.web and context.mobile else ({INSTALL})'


def quality_gate(sandbox: Sandbox) -> list[str]:
    script = "scripts/quality-gate.sh"
    names = {
        "context.app_name": "product",
        "context.template_version": "1.0.0",
        FRONTEND: "web",
        INSTALL: "web-install",
        INSTALLS: "web-install",
    }
    sandbox.render(f"templates/common/__strict__/{script}", script, names)
    program(sandbox.root / "baukit.toml", '[quality]\nprofile = "strict"\n')
    program(sandbox.root / "web/package.json", '{"packageManager": "pnpm@1.0.0"}')
    program(sandbox.root / "compose.yaml", "services:\n  postgres:\n    image: postgres:18\n")
    return ["sh", script, "--test-postgres"]


STRICT_MANIFEST = """[quality]
profile = "strict"
critical_paths = ["e2e/tests/start.spec.ts"]
webkit_repeats = 3
[dependencies.baukit]
source = "path"
path = "rust"
"""
FAKE_COUNTS = "import sys\nsys.exit(sys.argv[1] == 'find-covered')\n"
FAKE_FUZZ_OR_KANI = """#!/bin/sh
case "$2 ${3:-}" in
  "fuzz list") printf 'alpha\\nbeta\\n' ;;
  "fuzz run" | "-p "*) exec waited-for ;;
esac
"""


def quality_gate_step(step: str) -> Script:
    def run_step(sandbox: Sandbox) -> list[str]:
        shell, script, _ = quality_gate(sandbox)
        program(sandbox.root / "baukit.toml", STRICT_MANIFEST)
        program(sandbox.root / "scripts/gate_counts.py", FAKE_COUNTS)
        program(sandbox.root / "backend/Cargo.lock", "")
        program(sandbox.root / "backend/fuzz/Cargo.toml", "")
        program(sandbox.root / "backend/crates/app/src/lib.rs", "#[cfg(kani)]\n")
        program(sandbox.root / "web/e2e/tests/start.spec.ts", "")
        version = re.search(r"^kani_version=(\S+)$", (sandbox.root / script).read_text(), re.M)
        assert version
        program(sandbox.root / f".tools/kani-{version[1]}/bin/cargo-kani", "")
        sandbox.fake("cargo", FAKE_FUZZ_OR_KANI)
        sandbox.fake("rustc", "#!/bin/sh\necho 'host: x86_64-unknown-linux-gnu'\n")
        sandbox.fake("corepack", "#!/bin/sh\nexec waited-for\n")
        sandbox.environment |= {
            "BAUKIT_GATE_RUN_ID": "run",
            "BAUKIT_E2E_NETWORK_ISOLATION": "0",
            "BAUKIT_FUZZ_JOBS": "2",
        }
        return [shell, script, "--step", step]

    return run_step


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


def keycloak_theme_with_a_slow_start(sandbox: Sandbox) -> list[str]:
    command = keycloak_theme(sandbox)
    docker = sandbox.programs / "docker"
    starts = 'compose\\ *" up "*) '
    text = docker.read_text()
    assert starts in text
    docker.write_text(text.replace(starts, f"{starts}echo $$ >> processes; /bin/sleep 2; "))
    return command


def backend_image_smoke(sandbox: Sandbox) -> list[str]:
    script = "scripts/backend-image-smoke.sh"
    names = {
        "context.app_name": "product",
        "context.app_env": "PRODUCT",
        "context.app_crate": "product",
    }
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


def end_to_end_recipe(platform: str) -> Script:
    def recipe(sandbox: Sandbox) -> list[str]:
        text = (ROOT / "templates/backend/Makefile").read_text()
        rule = re.search(rf"^e2e-{platform}:\n(?:\t.*\n)+", text, re.MULTILINE)
        assert rule
        program(sandbox.root / "Makefile", ".SHELLFLAGS = -xc\n" + rule[0])
        sandbox.fake("fake-make", FAKE_MAKE)
        return ["make", "MAKE=fake-make", f"e2e-{platform}"]

    return recipe


def models_inductive(sandbox: Sandbox) -> list[str]:
    script = "scripts/models-inductive.sh"
    sandbox.copy(f"templates/common/{script}")
    definitions = "IndInv == TRUE\nIndInit == TRUE\nSafety == TRUE\nIndInitIsEmpty == TRUE\n"
    program(sandbox.root / "models/Spec/Spec.tla", f"CInit == TRUE\n{definitions}")
    sandbox.fake("java", "#!/bin/sh\nsignal_at\n")
    sandbox.fake("curl", '#!/bin/sh\nsignal_at\n: >"$6"\nsignal_at\n')
    sandbox.fake("tar", FAKE_UNPACK)
    sha256 = next(
        line.partition("=")[2]
        for line in (ROOT / "templates/common" / script).read_text().splitlines()
        if line.startswith("apalache_sha256=")
    )
    sandbox.fake("sha256sum", f"#!/bin/sh\necho {sha256}\n")
    sandbox.environment |= {
        "MODELS_DIR": str(sandbox.root / "models"),
        "MODELS_TOOLS_DIR": str(sandbox.root / "tools"),
    }
    return ["sh", f"templates/common/{script}"]


SCRIPTS: dict[str, Script] = {
    "quality-gate.sh": quality_gate,
    "backend-image-smoke.sh": backend_image_smoke,
    "image-smoke.sh": web_image_smoke,
    "test-keycloak-theme-patches.sh": keycloak_theme,
    "make e2e-android": end_to_end_recipe("android"),
    "make e2e-ios": end_to_end_recipe("ios"),
    "models-inductive.sh": models_inductive,
}
LONG_STEPS = {
    f"quality-gate.sh --step {step}": quality_gate_step(step)
    for step in ("fuzz", "kani", "webkit-repeats")
}
NAMES_OF_THEIR_OWN = (
    "quality-gate.sh",
    "backend-image-smoke.sh",
    "image-smoke.sh",
    "test-keycloak-theme-patches.sh",
)


class SignalCleanupTest(unittest.TestCase):
    def test_a_signal_at_any_command_leaves_nothing(self) -> None:
        assert_cleaned_up(self, SCRIPTS)

    @needs_a_preloaded_library
    def test_a_signal_right_after_any_fork_leaves_nothing(self) -> None:
        assert_cleaned_up_at_each_fork(
            self,
            {"test-keycloak-theme-patches.sh": keycloak_theme_with_a_slow_start},
            own_status=1,
        )

    @needs_a_preloaded_library
    def test_a_signal_right_after_any_fork_ends_a_long_step(self) -> None:
        assert_cleaned_up_at_each_fork(self, LONG_STEPS, hang=True)

    def test_a_container_or_project_name_has_a_random_part(self) -> None:
        assert_names_of_its_own(self, {name: SCRIPTS[name] for name in NAMES_OF_THEIR_OWN})


if __name__ == "__main__":
    unittest.main()
