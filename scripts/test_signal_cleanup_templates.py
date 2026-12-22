"""Stop signals at the scripts of a generated product, see signal_sandbox.py."""

from __future__ import annotations

import re
import shutil
import unittest

from signal_sandbox import (
    ROOT,
    Sandbox,
    Script,
    assert_cleaned_up,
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


FRONTEND = '"web" if context.web else "mobile"'


def quality_gate(sandbox: Sandbox) -> list[str]:
    script = "scripts/quality-gate.sh"
    names = {"context.app_name": "product", FRONTEND: "web"}
    sandbox.render(f"templates/common/__strict__/{script}", script, names)
    program(sandbox.root / "baukit.toml", '[quality]\nprofile = "strict"\n')
    program(sandbox.root / "web/package.json", '{"packageManager": "pnpm@1.0.0"}')
    program(sandbox.root / "compose.yaml", "services:\n  postgres:\n    image: postgres:18\n")
    return ["sh", script, "--test-postgres"]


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


def end_to_end_recipe(platform: str) -> Script:
    def recipe(sandbox: Sandbox) -> list[str]:
        text = (ROOT / "templates/backend/Makefile").read_text()
        rule = re.search(rf"^e2e-{platform}:\n(?:\t.*\n)+", text, re.MULTILINE)
        assert rule
        program(sandbox.root / "Makefile", ".SHELLFLAGS = -xc\n" + rule[0])
        sandbox.fake("fake-make", FAKE_MAKE)
        return ["make", "MAKE=fake-make", f"e2e-{platform}"]

    return recipe


SCRIPTS: dict[str, Script] = {
    "quality-gate.sh": quality_gate,
    "backend-image-smoke.sh": backend_image_smoke,
    "image-smoke.sh": web_image_smoke,
    "test-keycloak-theme-patches.sh": keycloak_theme,
    "make e2e-android": end_to_end_recipe("android"),
    "make e2e-ios": end_to_end_recipe("ios"),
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

    def test_a_container_or_project_name_has_a_random_part(self) -> None:
        assert_names_of_its_own(self, {name: SCRIPTS[name] for name in NAMES_OF_THEIR_OWN})


if __name__ == "__main__":
    unittest.main()
