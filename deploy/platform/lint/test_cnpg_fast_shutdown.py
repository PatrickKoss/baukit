from __future__ import annotations

import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
SCANNED_ROOTS = ("deploy", "templates")
SCANNED_SUFFIXES = {".yaml", ".yml", ".sh", ".j2"}
SKIPPED_PARTS = {".helm-cache", ".tools", "node_modules", "target"}
POLICY_TEST_CASES = Path("deploy/platform/lint/ci-policies/tests/cnpg-cluster-fast-shutdown")
KIND_LINE = re.compile(r"^(?P<indent>\s*)kind: Cluster\s*$")
API_LINE = re.compile(r"^\s*apiVersion: postgresql\.cnpg\.io/")
FAST_SHUTDOWN = "smartShutdownTimeout: 0"


def indent_of(line: str) -> int:
    return len(line) - len(line.lstrip())


def spec_has_fast_shutdown(lines: list[str], start: int, indent: int) -> bool:
    spec_index = next(
        (
            index
            for index in range(start, len(lines))
            if lines[index].strip() == "spec:" and indent_of(lines[index]) == indent
        ),
        None,
    )
    if spec_index is None:
        return False
    for line in lines[spec_index + 1 :]:
        if line.strip() and indent_of(line) <= indent:
            return False
        if line.strip() == FAST_SHUTDOWN and indent_of(line) == indent + 2:
            return True
    return False


def clusters_without_fast_shutdown(text: str) -> list[int]:
    """Return the 1-based line of every CNPG Cluster whose spec lacks smartShutdownTimeout: 0."""
    lines = text.splitlines()
    missing = []
    for index, line in enumerate(lines):
        match = KIND_LINE.match(line)
        if not match or index == 0 or not API_LINE.match(lines[index - 1]):
            continue
        if not spec_has_fast_shutdown(lines, index + 1, len(match["indent"])):
            missing.append(index + 1)
    return missing


def scanned_files() -> list[Path]:
    files = []
    for root in SCANNED_ROOTS:
        for path in (REPO / root).rglob("*"):
            if path.suffix not in SCANNED_SUFFIXES or not path.is_file():
                continue
            relative = path.relative_to(REPO)
            skipped = SKIPPED_PARTS.intersection(relative.parts)
            if skipped or relative.is_relative_to(POLICY_TEST_CASES):
                continue
            files.append(path)
    return files


class FastShutdownTest(unittest.TestCase):
    def test_cluster_without_the_field_is_reported(self) -> None:
        text = (
            "apiVersion: postgresql.cnpg.io/v1\nkind: Cluster\nmetadata:\n  name: db\n"
            "spec:\n  instances: 1\n  storage:\n    size: 1Gi\n"
        )
        self.assertEqual(clusters_without_fast_shutdown(text), [2])

    def test_smart_wait_is_reported(self) -> None:
        text = (
            "apiVersion: postgresql.cnpg.io/v1\nkind: Cluster\nspec:\n  smartShutdownTimeout: 180\n"
        )
        self.assertEqual(clusters_without_fast_shutdown(text), [2])

    def test_field_of_a_later_document_does_not_count(self) -> None:
        text = (
            "  - |\n    apiVersion: postgresql.cnpg.io/v1\n    kind: Cluster\n    spec:\n"
            "      instances: 1\n  - |\n    spec:\n      smartShutdownTimeout: 0\n"
        )
        self.assertEqual(clusters_without_fast_shutdown(text), [3])

    def test_embedded_cluster_with_the_field_passes(self) -> None:
        text = (
            "cat <<EOF\napiVersion: postgresql.cnpg.io/v1\nkind: Cluster\nspec:\n"
            "  instances: 1\n  smartShutdownTimeout: 0\nEOF\n"
            "apiVersion: rbac.authorization.k8s.io/v1\nkind: Cluster\nspec: {}\n"
        )
        self.assertEqual(clusters_without_fast_shutdown(text), [])

    def test_every_shipped_cluster_skips_the_smart_shutdown(self) -> None:
        findings = [
            f"{path.relative_to(REPO)}:{line}"
            for path in scanned_files()
            for line in clusters_without_fast_shutdown(path.read_text(errors="replace"))
        ]
        self.assertEqual(findings, [], "CNPG Clusters must set smartShutdownTimeout: 0")


if __name__ == "__main__":
    unittest.main()
