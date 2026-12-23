import contextlib
import io
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import check
import egress

KNOWN_BAD = Path(__file__).resolve().parent / "known-bad"


def run(*argv: str) -> tuple[int, str]:
    errors = io.StringIO()
    with contextlib.redirect_stderr(errors), contextlib.redirect_stdout(io.StringIO()):
        status = check.main(list(argv))
    return status, errors.getvalue()


class PolicySmtTest(unittest.TestCase):
    def test_committed_rbac_and_policies_satisfy_every_query(self) -> None:
        self.assertEqual(run(), (0, ""))

    def test_known_bad_aggregated_role_is_sat(self) -> None:
        status, errors = run("--extra", str(KNOWN_BAD))
        self.assertEqual(status, 1)
        self.assertIn("sat aggregated-roles", errors)
        self.assertIn("baukit-tenant-known-bad-edit", errors)
        self.assertIn("secrets", errors)

    def test_an_edited_policy_fails_until_its_encoding_is_updated(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            for path in check.POLICIES.glob("*.yaml"):
                edited = path.read_text().replace('orValue("") == ""', 'orValue("") != ""')
                (Path(directory) / path.name).write_text(edited)
            with mock.patch.object(check, "POLICIES", Path(directory)):
                (finding,) = check.query_policy_pins()
        self.assertEqual(finding.query, "policy-pin")
        self.assertIn("restrict-rbac-escalation.yaml changed", finding.detail)


class EgressSmtTest(unittest.TestCase):
    def test_generated_tables_keep_private_space_behind_allow_private(self) -> None:
        self.assertEqual(egress.findings(egress.load(egress.TABLES)), [])

    def test_tables_without_the_shared_range_are_sat(self) -> None:
        found = egress.findings(egress.load(KNOWN_BAD / "egress-without-shared-range.json"))
        self.assertIn("PublicOnly permits", found[0])
        self.assertTrue(any("shared 100.64.0.0/10" in finding for finding in found))
        self.assertTrue(any(" 64:ff9b::" in finding for finding in found))


if __name__ == "__main__":
    unittest.main()
