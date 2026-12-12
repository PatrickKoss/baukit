from __future__ import annotations

import unittest
from pathlib import Path

import yaml

POLICY = (
    Path(__file__).resolve().parent.parent
    / "kyverno-policies/policies/disallow-sa-token-automount.yaml"
)


class AutomountPolicyTest(unittest.TestCase):
    def test_running_pods_stay_patchable(self) -> None:
        policy = yaml.safe_load(POLICY.read_text())
        operations = {
            operation
            for rule in policy["spec"]["matchConstraints"]["resourceRules"]
            for operation in rule["operations"]
        }
        self.assertEqual(operations, {"CREATE"})


if __name__ == "__main__":
    unittest.main()
