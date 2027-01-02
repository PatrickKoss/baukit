"""Tests for `run.sh --three-nodes`, without a cluster."""

import importlib.util
import json
import os
import re
import shutil
import tempfile
import unittest
from pathlib import Path

import yaml

E2E = Path(__file__).resolve().parent
PLATFORM = E2E.parent
REPO = PLATFORM.parent.parent
RUN = E2E / "run.sh"
INGRESS_PEER = "baukit.dev/node-cidr-peer"
FLANNEL_ADDRESSES = ["10.42.0.0/32", "10.42.1.0/32", "10.42.2.0/32"]

spec = importlib.util.spec_from_file_location("process_runner", REPO / "scripts/process_runner.py")
process_runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(process_runner)


def bash(script, *args, **environment):
    result = process_runner.run_process(
        ["bash", "-c", f'source "{RUN}"\n{script}', "run.sh", *args],
        capture_output=True,
        text=True,
        env={
            **{key: value for key, value in os.environ.items() if not key.startswith("BAUKIT_E2E")},
            **environment,
        },
    )
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    return result.stdout


def settings(*args):
    names = "cluster_name cluster_lock artifacts_dir node_count server_memory overlay_dir"
    script = (
        f'parse_args "$@"\nfor name in {names}; do printf "%s=%s\\n" "$name" "${{!name}}"; done'
    )
    lines = bash(script, *args, XDG_CACHE_HOME="/xdg").splitlines()
    return dict(line.split("=", 1) for line in lines)


def mebibytes(value):
    return int(value.removesuffix("m"))


def kustomize(directory):
    tool = REPO / ".tools/bin/kustomize"
    executable = str(tool) if tool.exists() else shutil.which("kustomize")
    result = process_runner.run_process(
        [executable, "build", str(directory)], capture_output=True, text=True, check=True
    )
    return [document for document in yaml.safe_load_all(result.stdout) if document]


class TopologyTests(unittest.TestCase):
    def test_the_two_runs_share_no_cluster_lock_or_artifacts(self):
        one, three = settings(), settings("--three-nodes")
        self.assertEqual(one["cluster_name"], "baukit-platform-e2e")
        self.assertEqual(three["cluster_name"], "baukit-platform-e2e-nodes")
        self.assertEqual(one["cluster_lock"], "/xdg/baukit/platform-e2e.lock")
        self.assertEqual(three["cluster_lock"], "/xdg/baukit/platform-e2e-nodes.lock")
        self.assertNotEqual(one["artifacts_dir"], three["artifacts_dir"])

    def test_a_given_cluster_name_wins(self):
        given = settings("--cluster-name", "mine", "--three-nodes")
        self.assertEqual(given["cluster_name"], "mine")

    def test_three_nodes_get_the_memory_of_the_one_node_cluster(self):
        one, three = settings(), settings("--three-nodes")
        arguments = bash("parse_args --three-nodes; three_node_args").splitlines()
        agents = int(arguments[arguments.index("--agents") + 1])
        agent_memory = mebibytes(arguments[arguments.index("--agents-memory") + 1])
        self.assertEqual(int(three["node_count"]), agents + 1)
        total = mebibytes(three["server_memory"]) + agents * agent_memory
        self.assertEqual(total, mebibytes(one["server_memory"]))

    def test_the_agents_get_the_kubelet_settings_of_the_server(self):
        def kubelet(arguments, nodes):
            return {line.removesuffix(f"@{nodes}") for line in arguments if "kubelet" in line}

        agents = bash("three_node_args").splitlines()
        server = bash(
            'platform_local_kubelet_args; printf "%s\\n%s\\n" '
            '"$kubelet_image_gc_arg" "$kubelet_sync_frequency_arg"'
        ).splitlines()
        self.assertTrue(kubelet(server, "server:0") <= kubelet(agents, "agent:*"))
        self.assertIn("--protect-kernel-defaults@agent:*", agents)

    def test_every_node_test_runs_and_only_with_three_nodes(self):
        suites = 'parse_args "$@"; printf "%s\\n" "${test_dirs[@]}"'
        three = bash(suites, "--three-nodes").splitlines()
        node_tests = {str(path.parent) for path in E2E.glob("node-tests/*/chainsaw-test.yaml")}
        shared = {str(E2E / "tests" / name) for name in ("netpol", "admission", "traefik-edge")}
        self.assertEqual(set(three), node_tests | shared)
        self.assertEqual(bash(suites).splitlines(), [str(E2E / "tests")])
        one = bash(suites, "--three-nodes", "--suite", "webhook-placement").splitlines()
        self.assertEqual(one, [str(E2E / "node-tests/webhook-placement")])

    def test_the_run_needs_no_trace_build(self):
        needs = "needs_trace_fixture && echo yes || echo no"
        self.assertEqual(bash(f"parse_args --three-nodes; {needs}"), "no\n")
        self.assertEqual(bash(f"parse_args; {needs}"), "yes\n")

    def test_it_waits_until_all_three_nodes_registered(self):
        with tempfile.TemporaryDirectory() as directory:
            polls = Path(directory) / "polls"
            stub = (
                f"kubectl() {{ echo x >>{polls}; "
                f"for ((i = 0; i < $(wc -l <{polls}); i++)); do echo node/$i; done; }}\n"
            )
            bash(
                f"{stub}parse_args --three-nodes; wait_for_node_registration c",
                BAUKIT_E2E_NODE_POLL_SECONDS="0",
            )
            self.assertEqual(len(polls.read_text().splitlines()), 3)

    def test_the_keycloak_secrets_follow_the_component(self):
        stub = (
            'platform_ensure_namespace() { echo "namespace $1"; }\n'
            'platform_apply_secret() { echo "$1/$2"; }\n'
        )
        run = "apply_keycloak_identity"
        three = bash(f"{stub}parse_args --three-nodes; {run}").splitlines()
        self.assertEqual(three, ["postgres/keycloak-db-credentials"])
        one = bash(f"{stub}parse_args; {run}").splitlines()
        self.assertIn("namespace keycloak", one)
        self.assertIn("keycloak/keycloak-bootstrap-admin", one)


class OverlayTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.one = cls.kustomizations("overlay")
        cls.three = cls.kustomizations("overlay-three-nodes")
        cls.without = set(
            bash('parse_args --three-nodes; printf "%s\\n" "${without[@]}"').splitlines()
        )

    @staticmethod
    def kustomizations(directory):
        return {
            item["metadata"]["name"]: item["spec"]
            for item in kustomize(E2E / directory)
            if item["kind"] == "Kustomization"
        }

    def test_every_left_out_component_is_in_the_overlay(self):
        self.assertTrue(self.without <= set(self.three))

    def test_every_webhook_policy_admits_the_flannel_address_of_each_node(self):
        patched = {name for name in self.three if self.three[name] != self.one[name]}
        wanted = set()
        for name in set(self.three) - self.without:
            policies = [
                item
                for item in kustomize(REPO / self.three[name]["path"])
                if item["kind"] == "NetworkPolicy"
                and (item["metadata"].get("labels") or {}).get(INGRESS_PEER) == "ingress"
            ]
            if not policies:
                continue
            wanted.add(name)
            for policy in policies:
                with self.subTest(kustomization=name, policy=policy["metadata"]["name"]):
                    peers = [peer for peer in policy["spec"]["ingress"][0]["from"]]
                    self.assertTrue(any("ipBlock" in peer for peer in peers))
            patch = self.three[name]["patches"][0]
            self.assertEqual(patch["target"]["labelSelector"], f"{INGRESS_PEER}=ingress")
            added = [item["value"]["ipBlock"]["cidr"] for item in yaml.safe_load(patch["patch"])]
            self.assertEqual(added, FLANNEL_ADDRESSES)
        self.assertTrue(wanted)
        self.assertEqual(patched, wanted)

    def test_no_patch_of_the_one_node_overlay_is_replaced(self):
        for name, one in self.one.items():
            if one.get("patches"):
                with self.subTest(kustomization=name):
                    self.assertEqual(self.three[name]["patches"], one["patches"])

    def test_e2e_overlay_trims_prometheus_and_rustfs_for_agent_headroom(self):
        obs = kustomize(REPO / self.three["e2e-observability"]["path"])
        prom = next(
            item
            for item in obs
            if item["kind"] == "HelmRelease"
            and item["metadata"]["name"] == "kube-prometheus-stack"
        )["spec"]["values"]["prometheus"]["prometheusSpec"]["resources"]
        self.assertEqual(prom["requests"]["memory"], "1024Mi")
        self.assertEqual(prom["limits"]["memory"], "1024Mi")

        foundation_patches = self.three["e2e-foundation"]["patches"]
        rustfs_patch = next(
            p for p in foundation_patches if p["target"].get("name") == "rustfs"
        )
        ops = {op["path"]: op["value"] for op in yaml.safe_load(rustfs_patch["patch"])}
        self.assertEqual(
            ops["/spec/template/spec/containers/0/resources/requests/memory"], "256Mi"
        )
        self.assertEqual(
            ops["/spec/template/spec/containers/0/resources/limits/memory"], "256Mi"
        )


class DatabaseTests(unittest.TestCase):
    def applied(self, *instances):
        with tempfile.TemporaryDirectory() as directory:
            manifest = Path(directory) / "manifest.yaml"
            kubectl = Path(directory) / "kubectl"
            kubectl.write_text(
                "#!/bin/sh\n"
                'case "$*" in\n'
                f"  *--as=*apply*) cat >{manifest} ;;\n"
                "  *nodes*control-plane*) printf 10.89.100.2 ;;\n"
                "  *nodes*) printf 10.89.100.3 ;;\n"
                "  *status.image*) printf image ;;\n"
                "esac\n"
            )
            kubectl.chmod(0o755)
            process_runner.run_process(
                [str(E2E / "trace-fixture.sh"), "database", "ns", "db", *instances],
                env={**os.environ, "PATH": f"{directory}:{os.environ['PATH']}"},
                capture_output=True,
                text=True,
                check=True,
            )
            return {item["kind"]: item for item in yaml.safe_load_all(manifest.read_text())}

    def test_two_instances_must_run_on_two_nodes(self):
        cluster = self.applied("2")["Cluster"]["spec"]
        self.assertEqual(cluster["instances"], 2)
        self.assertEqual(cluster["affinity"]["podAntiAffinityType"], "required")
        self.assertEqual(cluster["affinity"]["topologyKey"], "kubernetes.io/hostname")

    def test_one_instance_has_no_placement_rule(self):
        cluster = self.applied()["Cluster"]["spec"]
        self.assertEqual((cluster["instances"], cluster["affinity"]), (1, {}))

    def test_the_server_has_the_login_that_the_grants_migration_names(self):
        initdb = self.applied()["Cluster"]["spec"]["bootstrap"]["initdb"]
        login = "CREATE ROLE trace_fixture_app LOGIN PASSWORD 'app'"
        self.assertEqual(initdb["postInitSQL"], [login])

    def test_the_instances_reach_the_api_server_on_the_control_plane_node(self):
        policy = json.dumps(self.applied("2")["NetworkPolicy"])
        self.assertIn("10.89.100.2/32", policy)
        self.assertNotIn("10.89.100.3/32", policy)


class SuiteTests(unittest.TestCase):
    def test_the_netpol_suite_probes_across_nodes_only_when_there_are_several(self):
        suite = yaml.safe_load((E2E / "tests/netpol/chainsaw-test.yaml").read_text())
        step = next(item for item in suite["spec"]["steps"] if item["name"] == "probe-matrix")
        script = step["try"][0]["script"]["content"]
        stub = 'python3() { printf "%s\\n" "$*"; }\n'
        self.assertIn("--across-nodes", bash(stub + script, BAUKIT_E2E_NODES="3"))
        self.assertNotRegex(bash(stub + script, BAUKIT_E2E_NODES="1"), r"--across|--skip")

    def test_every_script_of_the_node_tests_parses(self):
        for path in E2E.glob("node-tests/*/chainsaw-test.yaml"):
            text = path.read_text()
            suite = yaml.safe_load(text)
            self.assertEqual(suite["metadata"]["name"], path.parent.name)
            for step in suite["spec"]["steps"]:
                for operation in step["try"] + step.get("finally", []) + step.get("catch", []):
                    process_runner.run_process(
                        ["sh", "-n"], input=operation["script"]["content"], text=True, check=True
                    )
            for used in re.findall(r"\.\./\.\./[\w./-]+", text):
                self.assertTrue((path.parent / used).exists(), used)


if __name__ == "__main__":
    unittest.main()
