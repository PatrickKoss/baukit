"""Stop signals at the scripts under deploy/, see signal_sandbox.py."""

from __future__ import annotations

import textwrap
import unittest

import yaml
from signal_sandbox import (
    ROOT,
    Sandbox,
    Script,
    assert_cleaned_up,
    deploy_tools,
    program,
)

FAKE_KUBECTL = """#!/bin/sh
signal_at
case "$*" in
  *"get cluster"*) echo 10Gi ;;
  *"get backup"*) echo completed ;;
  apply\\ *)
    ! grep -q '^kind: Cluster' || touch "$FAKE_STATE/left-restore-cluster"
    signal_at ;;
  *" wait "*) exit 1 ;;
  *"delete cluster"*) /bin/rm -f "$FAKE_STATE/left-restore-cluster" ;;
  *port-forward*) exec waited-for ;;
esac
"""


def platform_validate(sandbox: Sandbox) -> list[str]:
    sandbox.copy("deploy/platform/validate.sh")
    deploy_tools(sandbox, "kustomize", "kubeconform", "helm", "flux", "kyverno")
    return ["bash", "deploy/platform/validate.sh"]


def observability_rules(sandbox: Sandbox) -> list[str]:
    sandbox.copy("deploy/observability/lint/check-rules.sh")
    deploy_tools(sandbox, "promtool", "pint")
    program(sandbox.root / "pack/alerts/a.yml", "")
    program(sandbox.root / "pack/tests/a.test.yml", "rule_files: [../alerts/a.yml]\n")
    return ["bash", "deploy/observability/lint/check-rules.sh", "pack"]


def observe_forward(sandbox: Sandbox) -> list[str]:
    sandbox.copy("deploy/platform/observe-forward.sh", "deploy/platform/runtime-identity.sh")
    deploy_tools(sandbox, "kubectl")
    program(sandbox.root / ".tools/bin/kubectl", FAKE_KUBECTL)
    sandbox.environment["BAUKIT_OBSERVE_STATE_DIR"] = str(sandbox.temporary)
    return ["bash", "deploy/platform/observe-forward.sh", "--free-ports"]


def restore_test(sandbox: Sandbox) -> list[str]:
    documents = yaml.safe_load_all(
        (ROOT / "deploy/platform/postgres-cluster/restore-test.yaml").read_text()
    )
    job = next(document for document in documents if document["kind"] == "CronJob")
    pod = job["spec"]["jobTemplate"]["spec"]["template"]["spec"]
    container = pod["containers"][0]
    sandbox.fake("kubectl", FAKE_KUBECTL)
    program(sandbox.root / "restore.sh", "set -e\n" + textwrap.dedent(container["args"][0]))
    program(sandbox.root / "sentinel", "token")
    sandbox.environment |= {
        item["name"]: item.get("value", item["name"].lower()) for item in container["env"]
    }
    sandbox.environment |= {
        "WORK_DIR": str(sandbox.root),
        "SENTINEL_FILE": str(sandbox.root / "sentinel"),
        "RESTORE_VOLUME_ON_NODE_DISK": "false",
    }
    return ["sh", "restore.sh"]


SCRIPTS: dict[str, Script] = {
    "validate.sh": platform_validate,
    "check-rules.sh": observability_rules,
    "observe-forward.sh": observe_forward,
    "restore-test.yaml": restore_test,
}


class SignalCleanupTest(unittest.TestCase):
    def test_a_signal_at_any_command_leaves_nothing(self) -> None:
        assert_cleaned_up(self, SCRIPTS, waiting=("check-rules.sh", "observe-forward.sh"))


if __name__ == "__main__":
    unittest.main()
