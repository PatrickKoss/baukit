#!/usr/bin/env python3

import json
import os
import re
import sys
import tomllib
import unittest
from collections.abc import Iterator
from pathlib import Path, PurePosixPath

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
GITHUB = ROOT / ".github"
COREPACK_MANIFEST = GITHUB / "corepack/package.json"
PRODUCT_PARTS = {"backend", "web", "mobile"}
BUILD_FOLDERS = {"node_modules", "target", "dist", "build", "coverage"}
TOOLCHAIN_INPUT = re.compile(r'^\s*toolchain:\s*"?(.+?)"?\s*(?:#.*)?$', re.MULTILINE)
MSRV_OUTPUT = "$" + "{" + "{ steps.msrv.outputs.version }" + "}"
DATED_NIGHTLY = re.compile(r"^nightly-\d{4}-\d{2}-\d{2}$")
FUZZ_TOOLCHAIN_LINE = re.compile(r"^\s*fuzz_toolchain=(nightly-\d{4}-\d{2}-\d{2})$", re.MULTILINE)
NODE_INPUT = re.compile(r"""^[^#\n]*\bnode-version:\s*["']?([^\s"',}]+)""", re.MULTILINE)
NODE_IMAGE = re.compile(
    r"^\s*(?:ARG|FROM)\b.*?[\s=/\"']node:([\w.]+)", re.MULTILINE | re.IGNORECASE
)
NODE_FILES = {".nvmrc", ".node-version"}
COREPACK_INSTALL = re.compile(r"\bcorepack@([\w.]+)")
EXACT_VERSION = re.compile(r"\d+\.\d+\.\d+")
COMPARATOR = re.compile(r"(>=|<=|>|<|=|\^|~|)\s*v?(\d+|[xX*])(?:\.(\d+|[xX*]))?(?:\.(\d+|[xX*]))?")
VERSION_PARTS = 3

Version = tuple[int, ...]


def mise_tools() -> dict:
    return tomllib.loads((ROOT / "mise.toml").read_text())["tools"]


def mise_version(tool: str) -> str | None:
    entry = mise_tools().get(tool)
    return entry["version"] if isinstance(entry, dict) else entry


def pin_fixtures() -> list[str]:
    manifest = tomllib.loads((ROOT / "baukit.toml").read_text())
    folders = manifest.get("quality", {}).get("pin_fixtures", [])
    if not isinstance(folders, list) or not all(isinstance(folder, str) for folder in folders):
        raise TypeError("quality.pin_fixtures in baukit.toml must be a list of folders")
    return folders


def fixture_error(folder: str) -> str | None:
    path = PurePosixPath(folder)
    if str(path) != folder or not path.parts or path.is_absolute() or ".." in path.parts:
        return "must be a path from the repository root such as backend/tests/fixtures/app"
    if folder in PRODUCT_PARTS:
        return "is a part of the product"
    if not (ROOT / path).is_dir():
        return "is no folder"
    if not needs_an_entry(folder):
        return "names no version and holds no broken package.json, so remove it"
    return None


def needs_an_entry(folder: str) -> bool:
    below = [path for path in every_file() if path.is_relative_to(ROOT / folder)]
    if any(is_broken_manifest(path) for path in below):
        return True
    return bool(node_file_pins(below) or image_pins(below) or engines_of(below))


def is_broken_manifest(path: Path) -> bool:
    if path.name != "package.json":
        return False
    try:
        return not isinstance(json.loads(path.read_text()), dict)
    except ValueError:
        return True


def product_files() -> list[Path]:
    fixtures = [ROOT / folder for folder in pin_fixtures()]
    return [
        path
        for path in every_file()
        if not any(path.is_relative_to(fixture) for fixture in fixtures)
    ]


def every_file() -> Iterator[Path]:
    for folder, folders, names in os.walk(ROOT):
        folders[:] = sorted(
            name for name in folders if name not in BUILD_FOLDERS and not name.startswith(".")
        )
        yield from (Path(folder, name) for name in sorted(names))


def pins(pattern: re.Pattern[str], paths: list[Path]) -> dict[str, str]:
    found = {}
    for path in paths:
        text = path.read_text()
        for match in pattern.finditer(text):
            line = text.count("\n", 0, match.start(1)) + 1
            found[f"{path.relative_to(ROOT)}:{line}"] = match.group(1)
    return found


def dockerfiles(paths: list[Path]) -> list[Path]:
    return [path for path in paths if "Dockerfile" in path.name]


def image_pins(paths: list[Path]) -> dict[str, str]:
    return pins(NODE_IMAGE, dockerfiles(paths)) | pins(COREPACK_INSTALL, dockerfiles(paths))


def node_file_pins(paths: list[Path]) -> dict[str, str]:
    return {
        str(path.relative_to(ROOT)): path.read_text().strip().removeprefix("v")
        for path in paths
        if path.name in NODE_FILES
    }


def node_pins() -> dict[str, str]:
    workflows = sorted(path for path in GITHUB.rglob("*.y*ml") if path.is_file())
    files = product_files()
    found = pins(NODE_INPUT, workflows) | pins(NODE_IMAGE, dockerfiles(files))
    found |= node_file_pins(files)
    if version := mise_version("node"):
        found["mise.toml"] = version
    return found


def corepack_pins() -> dict[str, str]:
    found = pins(COREPACK_INSTALL, dockerfiles(product_files()))
    if COREPACK_MANIFEST.exists():
        manifest = json.loads(COREPACK_MANIFEST.read_text())
        found[str(COREPACK_MANIFEST.relative_to(ROOT))] = manifest["dependencies"]["corepack"]
    if version := mise_version("npm:corepack"):
        found["mise.toml"] = version
    return found


def node_engines() -> dict[str, str]:
    return engines_of(product_files())


def engines_of(paths: list[Path]) -> dict[str, str]:
    ranges = {}
    for path in paths:
        if path.name == "package.json":
            engines = json.loads(path.read_text()).get("engines", {})
            if "node" in engines:
                ranges[str(path.relative_to(ROOT))] = engines["node"]
    return ranges


def padded(parts: list[int]) -> Version:
    return tuple(parts + [0] * (VERSION_PARTS - len(parts)))


def raised(parts: list[int], count: int) -> Version:
    return padded([*parts[: count - 1], parts[count - 1] + 1])


def meets(version: Version, operator: str, parts: list[int]) -> bool:
    if not parts:
        return operator not in {"<", ">"}
    lowest, above = padded(parts), raised(parts, len(parts))
    if operator in {">=", "<", ">", "<="}:
        return {
            ">=": version >= lowest,
            "<": version < lowest,
            ">": version >= above,
            "<=": version < above,
        }[operator]
    if operator == "~":
        above = raised(parts, min(2, len(parts)))
    if operator == "^":
        first_nonzero = next((i for i, part in enumerate(parts, 1) if part), len(parts))
        above = raised(parts, first_nonzero)
    return lowest <= version < above


def accepts(engines: str, node: str) -> bool:
    version = tuple(int(part) for part in node.split("."))
    return any(accepts_all(alternative, version) for alternative in engines.split("||"))


def accepts_all(comparators: str, version: Version) -> bool:
    comparators = re.sub(r"(\S+)\s+-\s+(\S+)", r">=\1 <=\2", comparators).strip()
    if re.sub(r"\s+", "", COMPARATOR.sub("", comparators)):
        raise ValueError(f"cannot read the Node range {comparators!r}")
    return all(
        meets(version, operator, [int(part) for part in parts if part.isdigit()])
        for operator, *parts in COMPARATOR.findall(comparators)
    )


class RustToolchainPinTest(unittest.TestCase):
    def test_workflows_install_the_pinned_toolchain(self) -> None:
        allowed = {mise_version("rust"), MSRV_OUTPUT}
        nightlies: dict[str, list[str]] = {}
        for path in sorted((ROOT / ".github/workflows").glob("*.yml")):
            for toolchain in TOOLCHAIN_INPUT.findall(path.read_text()):
                with self.subTest(workflow=path.name, toolchain=toolchain):
                    if DATED_NIGHTLY.fullmatch(toolchain):
                        nightlies.setdefault(path.name, []).append(toolchain)
                    else:
                        self.assertIn(toolchain, allowed)
        gate_script = ROOT / "scripts/quality-gate.sh"
        if gate_script.exists():
            matches = FUZZ_TOOLCHAIN_LINE.findall(gate_script.read_text())
            if matches:
                nightlies["scripts/quality-gate.sh"] = matches
        versions = {version for found in nightlies.values() for version in found}
        self.assertLessEqual(len(versions), 1, f"dated nightly toolchains differ: {nightlies}")


class NodePinTest(unittest.TestCase):
    def assert_one_exact_version(self, tool: str, found: dict[str, str]) -> None:
        for place, version in found.items():
            with self.subTest(place=place):
                self.assertRegex(version, rf"\A{EXACT_VERSION.pattern}\Z")
        places = "\n".join(f"  {place}: {version}" for place, version in found.items())
        self.assertLessEqual(len(set(found.values())), 1, f"{tool} versions differ:\n{places}")

    def test_each_fixture_folder_hides_a_version(self) -> None:
        for folder in pin_fixtures():
            with self.subTest(folder=folder):
                error = fixture_error(folder)
                self.assertIsNone(error, f"quality.pin_fixtures: {folder!r} {error}")

    def test_every_place_names_one_node_version(self) -> None:
        self.assert_one_exact_version("Node", node_pins())

    def test_every_place_names_one_corepack_version(self) -> None:
        self.assert_one_exact_version("corepack", corepack_pins())

    def test_mise_puts_its_corepack_before_the_one_in_the_node_folder(self) -> None:
        if not node_engines():
            self.skipTest("no package.json names a Node version")
        tools = [tool for tool in mise_tools() if tool in {"node", "npm:corepack"}]
        self.assertEqual(
            tools, ["npm:corepack", "node"], 'mise.toml needs "npm:corepack", then node'
        )

    def test_engines_accept_the_pinned_node(self) -> None:
        for place, engines in node_engines().items():
            for node in sorted(set(node_pins().values())):
                with self.subTest(place=place, engines=engines, node=node):
                    self.assertTrue(accepts(engines, node))

    def test_ranges_follow_the_npm_rules(self) -> None:
        cases = {
            ">=24.0.0": True,
            ">= 24": True,
            "^22.22.2 || ^24.15.0 || >=26.0.0": True,
            "26": True,
            "26.x": True,
            "*": True,
            "^26.10.0": True,
            "~26.14": True,
            "24 - 26": True,
            ">26.13 <=26.14": True,
            "=26.14.0": True,
            "^24.0.0": False,
            "~26.13.0": False,
            ">=24 <26": False,
            ">26": False,
            "^26.14.1": False,
            "<26.14.0": False,
            "24.x || 25.x": False,
        }
        for engines, expected in cases.items():
            with self.subTest(engines=engines):
                self.assertEqual(accepts(engines, "26.14.0"), expected)


if __name__ == "__main__":
    unittest.main()
