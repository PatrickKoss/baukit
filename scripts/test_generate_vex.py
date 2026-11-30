import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/generate-vex.py"
TEMPLATE_COPY = ROOT / "templates/backend/scripts/generate-vex.py"
PRODUCT = "pkg:github/example/product@1.0.0"
STATUSES = {"not_affected", "affected", "fixed", "under_investigation"}


def load_generator():
    spec = importlib.util.spec_from_file_location("generate_vex", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


generate_vex = load_generator()


def openvex_problems(document: dict) -> list[str]:
    """Checks the required fields of the OpenVEX 0.2.0 specification."""
    problems = [
        f"missing {key}"
        for key in ("@context", "@id", "author", "timestamp", "version", "statements")
        if key not in document
    ]
    if not str(document.get("@context", "")).startswith("https://openvex.dev/ns/v"):
        problems.append("@context is not an OpenVEX namespace")
    for index, item in enumerate(document.get("statements", [])):
        if not item.get("vulnerability", {}).get("name"):
            problems.append(f"statement {index} has no vulnerability name")
        if not all(product.get("@id") for product in item.get("products", [])):
            problems.append(f"statement {index} has a product without @id")
        status = item.get("status")
        if status not in STATUSES:
            problems.append(f"statement {index} has status {status}")
        if status == "affected" and not item.get("action_statement"):
            problems.append(f"statement {index} is affected without an action_statement")
        if status == "not_affected" and not (
            item.get("justification") or item.get("impact_statement")
        ):
            problems.append(f"statement {index} is not_affected without a justification")
    return problems


class GenerateVexTest(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)

    def tearDown(self) -> None:
        self.directory.cleanup()

    def write(self, name: str, text: str) -> Path:
        path = self.root / name
        path.write_text(text, encoding="utf-8")
        return path

    def run_main(self, *arguments: str) -> tuple[int, dict | None]:
        output = self.root / "out.json"
        code = generate_vex.main(
            [*arguments, "--product", PRODUCT, "--today", "2026-12-01", "--output", str(output)]
        )
        return code, json.loads(output.read_text()) if output.exists() else None

    def test_dated_ignores_become_affected_statements(self) -> None:
        osv = self.write(
            "osv.toml",
            '[[IgnoredVulns]]\nid = "RUSTSEC-2026-0001"\nignoreUntil = 2027-01-15\n'
            'reason = "No fix available: foo is unmaintained."\n',
        )
        deny = self.write(
            "deny.toml",
            "[advisories]\n"
            'ignore = [{ id = "RUSTSEC-2026-0001", reason = "reached through bar" }]\n',
        )
        code, document = self.run_main("--osv", str(osv), "--deny", str(deny))
        self.assertEqual(code, 0)
        self.assertEqual(openvex_problems(document), [])
        [item] = document["statements"]
        self.assertEqual(item["vulnerability"]["name"], "RUSTSEC-2026-0001")
        self.assertEqual(item["products"], [{"@id": PRODUCT}])
        self.assertEqual(item["status"], "affected")
        self.assertIn("2027-01-15", item["action_statement"])
        self.assertIn("foo is unmaintained", item["action_statement"])
        self.assertIn("reached through bar", item["action_statement"])
        self.assertIn(str(deny), item["status_notes"])

    def test_expired_ignore_fails(self) -> None:
        osv = self.write(
            "osv.toml",
            "[[IgnoredVulns]]\n"
            'id = "GHSA-aaaa-bbbb-cccc"\nignoreUntil = 2026-11-30\nreason = "old"\n',
        )
        with self.assertRaisesRegex(generate_vex.IgnoreError, "GHSA-aaaa-bbbb-cccc expired"):
            generate_vex.collect([osv], [], generate_vex.dt.date(2026, 12, 1))
        code, document = self.run_main("--osv", str(osv))
        self.assertEqual(code, 1)
        self.assertIsNone(document)

    def test_osv_ignore_without_date_fails(self) -> None:
        osv = self.write("osv.toml", '[[IgnoredVulns]]\nid = "GHSA-aaaa-bbbb-cccc"\nreason = "x"\n')
        with self.assertRaisesRegex(generate_vex.IgnoreError, "no ignoreUntil date"):
            generate_vex.collect([osv], [], generate_vex.dt.date(2026, 12, 1))

    def test_deny_ignore_without_dated_osv_mirror_fails(self) -> None:
        deny = self.write(
            "deny.toml", '[advisories]\nignore = [{ id = "RUSTSEC-2026-0002", reason = "x" }]\n'
        )
        with self.assertRaisesRegex(generate_vex.IgnoreError, "RUSTSEC-2026-0002 has no date"):
            generate_vex.collect([], [deny], generate_vex.dt.date(2026, 12, 1))

    def test_repository_ignores_produce_a_valid_document(self) -> None:
        code, document = self.run_main(
            "--osv",
            str(ROOT / "osv-scanner.toml"),
            "--deny",
            str(ROOT / "rust/deny.toml"),
            "--deny",
            str(ROOT / "cli/deny.toml"),
        )
        self.assertEqual(code, 0)
        self.assertEqual(openvex_problems(document), [])
        self.assertTrue(document["statements"])

    def test_validator_rejects_an_affected_statement_without_action(self) -> None:
        broken = generate_vex.document([], [PRODUCT], "test", "2026-12-01T00:00:00Z")
        broken["statements"] = [
            {"vulnerability": {"name": "X"}, "products": [{"@id": PRODUCT}], "status": "affected"}
        ]
        self.assertEqual(
            openvex_problems(broken), ["statement 0 is affected without an action_statement"]
        )

    def test_template_copy_matches(self) -> None:
        self.assertEqual(TEMPLATE_COPY.read_bytes(), SCRIPT.read_bytes())


if __name__ == "__main__":
    unittest.main()
