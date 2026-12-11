import contextlib
import io
import unittest
from pathlib import Path

import check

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


if __name__ == "__main__":
    unittest.main()
