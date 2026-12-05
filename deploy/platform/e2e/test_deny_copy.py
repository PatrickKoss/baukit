import importlib.util
import io
import json
import sys
import unittest
from contextlib import redirect_stdout
from pathlib import Path

E2E = Path(__file__).resolve().parent
CASES = E2E / "tests/tenant-policies/cases"
CASE_FILES = {"deny.yaml", "admit.yaml"}
OPTIONAL_FILES = {"setup.yaml"}
# Audit policies that predate the assurance plan's KY-S and KY-R rules and have no Deny copy case.
NOT_TENANT_RULES = {
    "disallow-latest-image-tag",
    "protect-operations-ports",
    "require-container-resources",
    "restrict-image-registries",
    "restrict-wildcard-rbac",
}


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise ImportError(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


deny_copy = load("deny_copy", E2E / "deny_copy.py")
admission = load("test_admission_cases", E2E / "test_admission_cases.py")


def audit_policies():
    policies = {}
    for path in sorted(admission.POLICIES.glob("*.yaml")):
        for policy in admission.parse_file(path):
            if policy.get("kind") != "ValidatingPolicy":
                continue
            if policy["spec"].get("validationActions") == ["Audit"]:
                policies[policy["metadata"]["name"]] = policy
    return policies


def run(*argv, stdin=""):
    out = io.StringIO()
    saved = sys.stdin
    sys.stdin = io.StringIO(stdin)
    try:
        with redirect_stdout(out):
            code = deny_copy.main(list(argv))
    finally:
        sys.stdin = saved
    return code, out.getvalue()


class DenyCopyTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.audit = audit_policies()

    def test_every_tenant_audit_policy_has_a_copy(self):
        self.assertEqual(set(self.audit) - NOT_TENANT_RULES, set(deny_copy.COPIES))

    def test_copy_denies_only_in_its_namespace(self):
        for name in deny_copy.COPIES:
            with self.subTest(name):
                copy = deny_copy.deny_copy(self.audit[name])
                spec = copy["spec"]
                self.assertEqual(copy["metadata"]["name"], "e2e-deny-" + name)
                self.assertEqual(spec["validationActions"], ["Deny"])
                self.assertFalse(spec["evaluation"]["background"]["enabled"])
                labels = spec["matchConstraints"]["namespaceSelector"]["matchLabels"]
                self.assertEqual(labels[deny_copy.COPY_LABEL], name)
                self.assertEqual(spec["validations"], self.audit[name]["spec"]["validations"])
                for rule in spec["matchConstraints"]["resourceRules"]:
                    self.assertFalse(set(rule["resources"]) & deny_copy.CLUSTER_SCOPED)

    def test_copy_keeps_the_tenant_selector(self):
        copy = deny_copy.deny_copy(self.audit["require-workload-netpol"])
        labels = copy["spec"]["matchConstraints"]["namespaceSelector"]["matchLabels"]
        self.assertEqual(labels["baukit.dev/tenant"], "true")

    def test_copy_drops_cluster_scoped_resources(self):
        copy = deny_copy.deny_copy(self.audit["restrict-secret-list-rbac"])
        rules = copy["spec"]["matchConstraints"]["resourceRules"]
        self.assertEqual([r["resources"] for r in rules], [["roles"]])

    def test_policy_without_namespaced_resource_is_refused(self):
        policy = json.loads(json.dumps(self.audit["restrict-secret-list-rbac"]))
        policy["spec"]["matchConstraints"]["resourceRules"][0]["resources"] = ["clusterroles"]
        with self.assertRaisesRegex(deny_copy.CopyError, "no namespaced resource"):
            deny_copy.deny_copy(policy)

    def test_unknown_policy_is_refused(self):
        policy = self.audit["restrict-wildcard-rbac"]
        code, out = run("policy", stdin=json.dumps(policy))
        self.assertEqual((code, out), (1, ""))

    def test_policy_command_prints_the_copy(self):
        code, out = run("policy", stdin=json.dumps(self.audit["require-priorityclass"]))
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(out)["metadata"]["name"], "e2e-deny-require-priorityclass")

    def test_namespaces_carry_psa_and_tenant_labels(self):
        code, out = run("namespace", "require-pdb-for-replicated")
        labels = json.loads(out)["metadata"]["labels"]
        self.assertEqual(code, 0)
        self.assertEqual(labels["baukit.dev/tenant"], "true")
        self.assertEqual(labels["pod-security.kubernetes.io/enforce"], "restricted")
        labels = deny_copy.namespace("restrict-secret-list-rbac")["metadata"]["labels"]
        self.assertNotIn("baukit.dev/tenant", labels)

    def test_tenants_lists_tenant_namespaces(self):
        _, out = run("tenants")
        self.assertIn("e2e-deny-require-workload-netpol", out.split())
        self.assertNotIn("e2e-deny-restrict-secret-list-rbac", out.split())

    def test_cases_match_the_copies(self):
        self.assertEqual({p.name for p in CASES.iterdir() if p.is_dir()}, set(deny_copy.COPIES))
        for name in deny_copy.COPIES:
            files = {p.name for p in (CASES / name).iterdir()}
            self.assertEqual(CASE_FILES - files, set(), name)
            self.assertEqual(files - CASE_FILES - OPTIONAL_FILES, set(), name)
            policy = self.audit[name]
            for file in sorted(files):
                for manifest in admission.parse_file(CASES / name / file):
                    with self.subTest(case=name, file=file):
                        self.assertEqual(manifest["metadata"]["namespace"], "e2e-deny-" + name)
                        if file in CASE_FILES:
                            self.assertTrue(admission.policy_matches(policy, manifest))


if __name__ == "__main__":
    unittest.main()
