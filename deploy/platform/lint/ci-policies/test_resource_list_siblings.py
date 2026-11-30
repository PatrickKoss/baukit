"""Pin how kyverno apply resolves CEL resource.List against objects from the same render.

The answer decides how cross-resource rules run offline (KY-0). Resources passed with --resource
are invisible to resource.List: the call errors with "resource not found". The same objects passed
in a --context-file are listed, so the policy passes the Deployment with a PDB and fails the one
without. A Kyverno CLI upgrade that changes either answer fails this test.
"""

from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

import yaml
from run_ci_policies import run_command

SPIKE = Path(__file__).resolve().parent / "resource-list-siblings"
POLICY = SPIKE / "policy.yaml"
RESOURCES = SPIKE / "resources.yaml"


def apply(*extra: str) -> dict[str, tuple[str, str]]:
    code, output = run_command(
        ["kyverno", "apply", str(POLICY), f"--resource={RESOURCES}", "--policy-report", *extra]
    )
    if code not in (0, 1):
        raise AssertionError(output)
    report = yaml.safe_load(output[output.index("apiVersion:") :])
    return {
        result["resources"][0]["name"]: (result["result"], result.get("message", ""))
        for result in report.get("results") or []
    }


class ResourceListSiblingsTest(unittest.TestCase):
    def test_resource_list_does_not_see_resources_from_the_same_run(self) -> None:
        results = apply()
        self.assertEqual(set(results), {"with-pdb", "without-pdb"})
        for name, (outcome, message) in results.items():
            with self.subTest(deployment=name):
                self.assertEqual(outcome, "error")
                self.assertIn("poddisruptionbudgets.policy resource not found", message)

    def test_resource_list_sees_the_render_passed_as_context(self) -> None:
        context = {
            "apiVersion": "cli.kyverno.io/v1alpha1",
            "kind": "Context",
            "metadata": {"name": "render"},
            "spec": {"resources": list(yaml.safe_load_all(RESOURCES.read_text()))},
        }
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "context.json"
            path.write_text(json.dumps(context))
            results = apply(f"--context-file={path}")
        self.assertEqual(results["with-pdb"][0], "pass")
        self.assertEqual(results["without-pdb"], ("fail", "replicated Deployment has no PDB"))


if __name__ == "__main__":
    unittest.main()
