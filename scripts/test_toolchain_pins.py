from __future__ import annotations

import json
import re
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"
TOOLCHAIN_INPUT = re.compile(r'^\s*toolchain:\s*"?(.+?)"?\s*(?:#.*)?$', re.MULTILINE)
DATED_NIGHTLY = re.compile(r"^nightly-\d{4}-\d{2}-\d{2}$")
TEMPLATE_MSRV_OUTPUT = "{% raw %}${{ steps.msrv.outputs.version }}{% endraw %}"
TEMPLATE_WORKFLOW_FOLDERS = (
    "templates/common/.github/workflows",
    "templates/common/__strict__/__backend__/.github/workflows",
    "templates/backend/.github/workflows",
)
FUZZ_NIGHTLY_PLACES = {
    "scripts/fuzz.sh": re.compile(r"^toolchain=(nightly-\d{4}-\d{2}-\d{2})$", re.MULTILINE),
    "templates/common/__strict__/scripts/quality-gate.sh": re.compile(
        r"^\s*fuzz_toolchain=(nightly-\d{4}-\d{2}-\d{2})$", re.MULTILINE
    ),
    ".github/workflows/ci.yml": re.compile(
        r'^\s*toolchain:\s*"?(nightly-\d{4}-\d{2}-\d{2})"?\s*(?:#.*)?$', re.MULTILINE
    ),
    ".github/workflows/nightly.yml": re.compile(
        r'^\s*toolchain:\s*"?(nightly-\d{4}-\d{2}-\d{2})"?\s*(?:#.*)?$', re.MULTILINE
    ),
    "templates/common/.github/workflows/ci.yml": re.compile(
        r'^\s*toolchain:\s*"?(nightly-\d{4}-\d{2}-\d{2})"?\s*(?:#.*)?$', re.MULTILINE
    ),
    "templates/common/__strict__/__backend__/.github/workflows/nightly.yml": re.compile(
        r'^\s*toolchain:\s*"?(nightly-\d{4}-\d{2}-\d{2})"?\s*(?:#.*)?$', re.MULTILINE
    ),
}
NODE_PLACES = {
    "typescript/.nvmrc": r"^(\S+)$",
    "README.md": r"\bNode (\d+\.\d+\.\d+)",
    "docs/platform/compatibility-matrix.md": r"^\| Node \| (\S+) \|",
    "templates/common/mise.toml": r'^node = "([^"]+)"',
    "templates/web/web/Dockerfile.jinja": r"\bnode:([\d.]+)-alpine@sha256:",
}
NODE_INPUT = re.compile(r'^\s*node-version:\s*"?([^"\s#]+)"?', re.MULTILINE)
WORKFLOW_FOLDERS = (
    ".github/workflows",
    "templates/common/.github/workflows",
    "templates/web/.github/workflows",
)


def mise_tools(root: Path) -> dict:
    return tomllib.loads((root / "mise.toml").read_text())["tools"]


def node_versions(root: Path) -> dict[str, set[str]]:
    places = {
        path: set(re.findall(pattern, (root / path).read_text(), re.MULTILINE))
        for path, pattern in NODE_PLACES.items()
    }
    for folder in WORKFLOW_FOLDERS:
        for workflow in sorted((root / folder).glob("*.yml")):
            if versions := set(NODE_INPUT.findall(workflow.read_text())):
                places[str(workflow.relative_to(root))] = versions
    return places


def mise_rust_version(root: Path) -> str:
    rust = mise_tools(root)["rust"]
    return rust["version"] if isinstance(rust, dict) else rust


def msrv(root: Path) -> str:
    return tomllib.loads((root / "rust/Cargo.toml").read_text())["workspace"]["package"][
        "rust-version"
    ]


def workflow_toolchains(workflows: Path) -> dict[str, list[str]]:
    return {
        path.name: TOOLCHAIN_INPUT.findall(path.read_text())
        for path in sorted(workflows.glob("*.yml"))
    }


class ToolchainPinTest(unittest.TestCase):
    def test_ci_uses_the_local_gate_toolchain(self) -> None:
        allowed = {mise_rust_version(ROOT), msrv(ROOT)}
        for workflow, toolchains in workflow_toolchains(WORKFLOWS).items():
            for toolchain in toolchains:
                with self.subTest(workflow=workflow, toolchain=toolchain):
                    self.assertTrue(
                        toolchain in allowed or DATED_NIGHTLY.fullmatch(toolchain) is not None,
                        f"{workflow} installs unpinned or unexpected toolchain {toolchain!r}",
                    )

    def test_template_workflows_use_pinned_toolchains(self) -> None:
        allowed = {mise_rust_version(ROOT), TEMPLATE_MSRV_OUTPUT}
        for folder in TEMPLATE_WORKFLOW_FOLDERS:
            for workflow, toolchains in workflow_toolchains(ROOT / folder).items():
                for toolchain in toolchains:
                    with self.subTest(workflow=f"{folder}/{workflow}", toolchain=toolchain):
                        self.assertTrue(
                            toolchain in allowed or DATED_NIGHTLY.fullmatch(toolchain) is not None,
                            f"{folder}/{workflow} installs unexpected toolchain {toolchain!r}",
                        )

    def test_every_fuzz_place_names_one_dated_nightly(self) -> None:
        found: dict[str, list[str]] = {}
        for path, pattern in FUZZ_NIGHTLY_PLACES.items():
            matches = pattern.findall((ROOT / path).read_text())
            with self.subTest(path=path):
                self.assertTrue(matches, f"{path} does not name a dated nightly toolchain")
            found[path] = matches
        versions = {version for matches in found.values() for version in matches}
        self.assertEqual(len(versions), 1, f"dated nightly toolchains differ: {found}")

    def test_every_place_names_the_node_of_the_local_gate(self) -> None:
        pinned = mise_tools(ROOT)["node"]
        for place, versions in node_versions(ROOT).items():
            with self.subTest(place=place):
                self.assertEqual(versions, {pinned})

    def test_the_local_gate_uses_the_corepack_of_the_templates(self) -> None:
        bootstrap = ROOT / "templates/common/.github/corepack/package.json"
        version = json.loads(bootstrap.read_text())["dependencies"]["corepack"]
        pins = re.compile(r'"npm:corepack" = "([^"]+)"\nnode = "')
        for place in ("mise.toml", "templates/common/mise.toml"):
            with self.subTest(place=place):
                self.assertEqual(
                    pins.findall((ROOT / place).read_text()),
                    [version],
                    "corepack comes before node, or mise uses an older one in the Node folder",
                )


if __name__ == "__main__":
    unittest.main()
