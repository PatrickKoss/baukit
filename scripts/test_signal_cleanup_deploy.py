"""Stop signals at the scripts under deploy/, see signal_sandbox.py."""

from __future__ import annotations

import textwrap
import unittest

import yaml
from fork_stops import needs_a_preloaded_library
from signal_sandbox import (
    ROOT,
    Sandbox,
    Script,
    assert_cleaned_up,
    assert_cleaned_up_at_each_fork,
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
  *port-forward*)
    [ -z "$HANGS_UNTIL" ] || exec waited-for
    trap '/bin/rm -f "$FAKE_STATE/left-forward"; exit 1' HUP TERM EXIT
    touch "$FAKE_STATE/left-forward"
    echo $$ | tee -a "$FAKE_STATE/processes" > "$FAKE_STATE/forward"
    until [ -e "$FAKE_STATE/slept" ]; do /bin/sleep 0.01; done
    exit 1 ;;
esac
"""

# The pause between two looks at a port-forward ends once the port-forward has. So the script always
# looks twice, and each run of it has the same number of commands.
FAKE_SLEEP = """#!/bin/sh
[ "$1" = 1 ] && [ -z "$HANGS_UNTIL" ] || exec /bin/sleep "$@"
signal_at
until [ -s "$FAKE_STATE/forward" ] || [ -e "$FAKE_STATE/signalled" ]; do /bin/sleep 0.01; done
touch "$FAKE_STATE/slept"
while grep -qs '^State:.[^ZX]' "/proc/$(cat "$FAKE_STATE/forward")/status"; do /bin/sleep 0.01; done
"""


FAKE_PROGRAM = "#!/bin/sh\nsignal_at\n"

FAKE_K3D = """#!/bin/sh
case "$*" in *" delete "*) removal || exit 1 ;; *) signal_at ;; esac
case "$1 $2" in
  *" create") touch "$FAKE_STATE/left-$1" ;;
  *" delete") /bin/rm -f "$FAKE_STATE/left-$1" ;;
esac
signal_at
"""

PLATFORM_E2E = """#!/usr/bin/env bash
source deploy/platform/e2e/run.sh
for replaced in require_tools hold_heavy_slot registry_mirrors_start registry_mirrors_detach \\
  wait_for_node_registration platform_label_system_namespaces premint_assertion_expiring_token \\
  push_built_echo_images check_pod_security_default apply_runtime_identity \\
  apply_keycloak_identity install_flux wait_for_platform run_tests kube_bench_report kubectl \\
  collect_artifacts; do
  eval "$replaced() { :; }"
done
platform_k3s_image() { echo k3s; }
registry_mirrors_k3s_config() { :; }
registry_mirrors_cluster_args() { :; }
k3d_create_local_cluster() { k3d cluster create; }
free_subnet() { echo 10.0.0.0/24; }
free_ports() { echo 1 2 3; }
prepare_snapshot() { waited-for || true; }
build_echo_images() { waited-for || true; }
sample_stats() { exec waited-for; }
start_snapshot() {
  snapshot_container=git
  docker run -d --name git image >/dev/null
}
main --suite smoke
"""


def platform_validate(sandbox: Sandbox) -> list[str]:
    sandbox.copy("deploy/platform/validate.sh")
    deploy_tools(sandbox, "kustomize", "kubeconform", "helm", "flux", "kyverno", "pyyaml")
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
    sandbox.fake("sleep", FAKE_SLEEP)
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


def verify_observability(sandbox: Sandbox) -> list[str]:
    sandbox.copy("deploy/observability/verify/verify-observability.sh")
    program(sandbox.root / "deploy/observability/lint/check-rules.sh", FAKE_PROGRAM)
    sandbox.fake("python3", FAKE_PROGRAM)
    sandbox.fake("curl", '#!/bin/sh\nsignal_at\ncase "$*" in *write-out*) printf 404 ;; esac\n')
    program(sandbox.root / "api.log", "")
    program(sandbox.root / "forbidden", "")
    sandbox.environment |= {
        "SMOKE_VERIFY_LOG_FILES": "api.log",
        "SMOKE_VERIFY_FORBIDDEN_VALUES_FILE": "forbidden",
    }
    return ["sh", "deploy/observability/verify/verify-observability.sh", "SMOKE"]


def k3d_smoke(sandbox: Sandbox) -> list[str]:
    sandbox.copy("deploy/smoke/k3d-smoke.sh")
    program(
        sandbox.root / "deploy/platform/local-git-http.sh",
        "platform_k3s_image() { echo k3s; }\n"
        "platform_local_kubelet_args() { :; }\n"
        "platform_require_cgroup_v2() { :; }\n"
        "platform_pull_cluster_images() { :; }\n",
    )
    program(
        sandbox.root / "deploy/platform/registry-mirrors.sh",
        "registry_mirrors_running() { return 1; }\nregistry_mirrors_detach() { :; }\n",
    )
    program(sandbox.root / "deploy/smoke/kyverno-enforce.sh", FAKE_PROGRAM)
    for chart in ("chart/baukit-app", "observability"):
        program(sandbox.root / "deploy" / chart / "Chart.yaml", "name: chart\n")
    program(sandbox.root / "values.yaml", "{}\n")
    sandbox.fake("k3d", FAKE_K3D)
    sandbox.fake("helm", FAKE_PROGRAM)
    sandbox.fake("curl", FAKE_PROGRAM)
    sandbox.fake(
        "kubectl",
        '#!/bin/sh\nsignal_at\ncase "$*" in\n'
        "  *port-forward*) exec waited-for ;;\n"
        "  *jsonpath*) echo 1 ;;\nesac\n",
    )
    sandbox.environment |= {
        "BAUKIT_SMOKE_PRODUCT": "product",
        "BAUKIT_SMOKE_VALUES_FILE": "values.yaml",
        "BAUKIT_SMOKE_IMAGES": "product:1",
        "BAUKIT_SMOKE_TOKEN_COMMAND": "none",
        "BAUKIT_SMOKE_K3D_API_PORT": "127.0.0.1:1",
    }
    return ["sh", "deploy/smoke/k3d-smoke.sh"]


def platform_e2e(sandbox: Sandbox) -> list[str]:
    sandbox.copy(
        "deploy/lib/tools.sh",
        "deploy/platform/flux-lockdown.sh",
        "deploy/platform/local-git-http.sh",
        "deploy/platform/pull-images.sh",
        "deploy/platform/registry-mirrors.sh",
        "deploy/platform/runtime-identity.sh",
        "deploy/platform/e2e/k3s-checks.sh",
        "deploy/platform/e2e/run.sh",
    )
    program(sandbox.root / "deploy/platform/e2e/tests/smoke/chainsaw-test.yaml", "")
    program(sandbox.root / "run.sh", PLATFORM_E2E)
    sandbox.fake("k3d", FAKE_K3D)
    sandbox.fake("curl", FAKE_PROGRAM)
    sandbox.environment["BAUKIT_E2E_STATE_DIR"] = str(sandbox.temporary)
    return ["bash", "run.sh"]


SCRIPTS: dict[str, Script] = {
    "validate.sh": platform_validate,
    "check-rules.sh": observability_rules,
    "observe-forward.sh": observe_forward,
    "restore-test.yaml": restore_test,
    "verify-observability.sh": verify_observability,
    "k3d-smoke.sh": k3d_smoke,
    "platform/e2e/run.sh": platform_e2e,
}


class SignalCleanupTest(unittest.TestCase):
    def test_a_signal_at_any_command_leaves_nothing(self) -> None:
        assert_cleaned_up(self, SCRIPTS, waiting=("check-rules.sh", "observe-forward.sh"))

    @needs_a_preloaded_library
    def test_a_signal_right_after_any_fork_leaves_nothing(self) -> None:
        assert_cleaned_up_at_each_fork(
            self, {"check-rules.sh": observability_rules}, own_status=1, hang=True
        )


if __name__ == "__main__":
    unittest.main()
