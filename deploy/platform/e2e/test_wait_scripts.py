import importlib.util
import json
import os
import tempfile
import unittest
from pathlib import Path

E2E = Path(__file__).resolve().parent
BACKGROUND_REPORT = E2E / "tests/admission/background-report.sh"
SENTINEL_MASTER = E2E / "tests/redis-tls/sentinel-master.sh"
SYNC_GATE = E2E / "tests/api-disruption/sync-gate.sh"
POLICY = "restrict-rbac-escalation"

# Each listing by kind stands for one poll. The scan adds a report per poll until REPORTS exist, and
# the ClusterRole report comes last.
SCANNING_KUBECTL = """#!/usr/bin/env bash
set -eu
count=$(cat "$STATE")
case "$*" in
  *jsonpath*)
    [ "$count" -ge "$REPORTS" ] || count=$((count + 1))
    echo "$count" >"$STATE"
    [ "$count" != "${API_ERROR_AT:-0}" ] || exit 1
    for _ in $(seq "$count"); do echo Pod; done ;;
  "get clusterpolicyreports"*)
    if [ "$count" -ge "${CLUSTER_ROLE_AT:-1000}" ]; then
      echo '{"items":[{"scope":{"kind":"ClusterRole"},
        "results":[{"policy":"restrict-rbac-escalation"}]}]}'
    else
      echo '{"items":[{"scope":{"kind":"Pod"}}]}'
    fi ;;
  *logs*) echo "scan log line" ;;
esac
"""

# Answers as redis-cli does while the supervisor stops and starts Sentinel, then names the master.
RESTARTING_SENTINEL_KUBECTL = """#!/usr/bin/env bash
count=$(cat "$STATE")
echo "$((count + 1))" >"$STATE"
if [ "$count" -ge "$ANSWERS_AFTER" ]; then
  printf 'redis-1.redis.suite.svc.cluster.local\\n6379\\n'
elif [ "$count" = 0 ]; then
  echo 'Error: Connection reset by peer' >&2
  exit 1
fi
"""

# Flux applies the Git ingress right after every patch, as a reconcile does that already ran when
# the patch arrived. It leaves objects alone that carry reconcile=disabled.
RECONCILING_KUBECTL = """#!/usr/bin/env python3
import json, os, sys
path, args = os.environ["STATE"], sys.argv[1:]
with open(path) as file:
    policy = json.load(file)
if "patch" in args and "networkpolicy" in args:
    patch = json.loads(args[args.index("-p") + 1])
    if isinstance(patch, list):
        policy["spec"]["ingress"] = patch[0]["value"]
        patch = {}
    policy["spec"] |= patch.get("spec", {})
    for key, value in patch.get("metadata", {}).get("annotations", {}).items():
        policy["annotations"].pop(key, None)
        if value is not None:
            policy["annotations"][key] = value
    with open(path, "w") as file:
        json.dump(policy, file)
if policy["annotations"].get("kustomize.toolkit.fluxcd.io/reconcile") != "disabled":
    policy["spec"]["ingress"] = policy["git"]
    with open(path, "w") as file:
        json.dump(policy, file)
if "configmap" in args and "get" in args and "traefik-sync-gate" in args:
    print(json.dumps({"data": {"ingress": json.dumps(policy["git"]), "restartedAt": ""}}))
elif "networkpolicy" in args and "get" in args:
    print(json.dumps(policy["spec"]["ingress"]))
elif "exec" in args and "nc" in args:
    sys.exit(0 if policy["spec"]["ingress"] else 1)
elif "pods" in args:
    print("traefik-old")
elif "restart" in args:
    print("rollout reached", file=sys.stderr)
    sys.exit(3)
"""


def load_process_runner():
    path = E2E.parents[2] / "scripts/process_runner.py"
    spec = importlib.util.spec_from_file_location("process_runner", path)
    if spec is None or spec.loader is None:
        raise ImportError(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


process_runner = load_process_runner()


class ScriptCase(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.state = self.root / "state"

    def run_script(self, script, *args, kubectl, state, **env):
        stub = self.root / "bin/kubectl"
        stub.parent.mkdir()
        stub.write_text(kubectl)
        stub.chmod(0o755)
        self.state.write_text(state)
        return process_runner.run_process(
            ["bash", str(script), *args],
            capture_output=True,
            text=True,
            env=os.environ
            | {
                "PATH": f"{stub.parent}:{os.environ['PATH']}",
                "STATE": str(self.state),
                "NAMESPACE": "suite",
            }
            | env,
        )


class BackgroundReportTests(ScriptCase):
    def wait(self, stall_seconds, **env):
        return self.run_script(
            BACKGROUND_REPORT,
            POLICY,
            stall_seconds,
            "0.5",
            kubectl=SCANNING_KUBECTL,
            state="0",
            **env,
        )

    def test_waits_longer_than_the_stall_limit_while_the_scan_reports(self):
        result = self.wait("2", REPORTS="8", CLUSTER_ROLE_AT="8")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_goes_on_after_a_failed_listing(self):
        result = self.wait("2", REPORTS="4", CLUSTER_ROLE_AT="4", API_ERROR_AT="2")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_fails_when_the_scan_stops_before_the_cluster_roles(self):
        result = self.wait("1", REPORTS="3")
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"no {POLICY} report on any ClusterRole", result.stderr)
        self.assertIn("3 Pod", result.stderr)
        self.assertIn("scan log line", result.stderr)


class SentinelMasterTests(ScriptCase):
    def ask(self, answers_after, wait_seconds):
        return self.run_script(
            SENTINEL_MASTER,
            "suite",
            "redis-0",
            wait_seconds,
            kubectl=RESTARTING_SENTINEL_KUBECTL,
            state="0",
            ANSWERS_AFTER=answers_after,
        )

    def test_asks_again_while_sentinel_restarts_for_a_renewed_certificate(self):
        result = self.ask("2", "20")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "redis-1.redis.suite.svc.cluster.local\n")

    def test_fails_when_sentinel_stays_away(self):
        result = self.ask("1000", "1")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        self.assertIn("the Sentinel of redis-0 named no master for 1s", result.stderr)


class SyncGateTests(ScriptCase):
    GIT_INGRESS = [{"from": [{"namespaceSelector": {}}]}]

    def policy(self, ingress, annotations):
        return json.dumps(
            {"git": self.GIT_INGRESS, "spec": {"ingress": ingress}, "annotations": annotations}
        )

    def test_a_reconcile_in_flight_does_not_undo_the_block(self):
        edge_load = self.root / "tests/edge-load.sh"
        edge_load.parent.mkdir()
        edge_load.write_text("exit 0\n")
        script = edge_load.with_name("sync-gate.sh")
        script.write_text(
            SYNC_GATE.read_text().replace(
                "enforce_deadline_seconds=60", "enforce_deadline_seconds=3"
            )
        )
        result = self.run_script(
            script,
            "run",
            kubectl=RECONCILING_KUBECTL,
            state=self.policy(self.GIT_INGRESS, {}),
        )
        self.assertIn("the sync target refuses traefik-old", result.stdout, result.stderr)
        self.assertIn("rollout reached", result.stderr)

    def test_restore_hands_the_policy_back_to_flux(self):
        disabled = {"kustomize.toolkit.fluxcd.io/reconcile": "disabled"}
        result = self.run_script(
            SYNC_GATE, "restore", kubectl=RECONCILING_KUBECTL, state=self.policy([], disabled)
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        policy = json.loads(self.state.read_text())
        self.assertEqual(policy["spec"]["ingress"], self.GIT_INGRESS)
        self.assertEqual(policy["annotations"], {})


if __name__ == "__main__":
    unittest.main()
