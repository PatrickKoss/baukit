import json
import tempfile
import unittest
from pathlib import Path

import proof_headers

ROOT = Path(__file__).resolve().parents[1]
CASES = ROOT / "fixtures/proof-headers/cases.json"


def parse(files):
    """The proofs and errors of one case, as `cli/src/check/proofs` reports them."""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        for name, text in files.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        proofs, errors = proof_headers.collect(root)
        errors += [error for proof in proofs for error in proof_headers.header_errors(proof, root)]
        names = [f"{proof.plan_id or '-'} {proof.name} [{proof.bounds or '-'}]" for proof in proofs]
        for found in proof_headers.collect_artifacts(root):
            names.append(f"{found.plan_id or '-'} {found.path}")
            errors += proof_headers.artifact_errors(found, root)
        return names, [error.removeprefix(f"{root}/") for error in errors]


class ProofHeaderFixtureTests(unittest.TestCase):
    def test_the_parser_agrees_with_the_shared_header_cases(self):
        for case in json.loads(CASES.read_text()):
            with self.subTest(case["name"]):
                proofs, errors = parse(case["files"])
                self.assertEqual(proofs, case["proofs"])
                self.assertEqual(errors, case["errors"])


if __name__ == "__main__":
    unittest.main()
