from __future__ import annotations

import ipaddress
import os
import re
import subprocess
import unittest
from pathlib import Path
from typing import Any

import yaml
from process_runner import run_process

PLATFORM = Path(__file__).resolve().parent.parent / "deploy/platform"
K3S = PLATFORM / "k3s"
BAREMETAL = K3S / "baremetal"
HELPER = PLATFORM / "local-git-http.sh"
CONFIG_MOUNT = "/etc/baukit/k3s/"
PLACEHOLDER = re.compile(r"\$\{([A-Z0-9_]+)\}")
AUDIT_RETENTION_PREFIX = "audit-log-max"
DOCUMENTED_AUDIT_MB_PER_DAY = 800
KUBELET_DEFAULT_MAX_PODS = 110
NODE_POD_RANGE = ipaddress.ip_network("10.42.0.0/24")
EVICTION_SIGNALS = {
    "memory.available",
    "nodefs.available",
    "nodefs.inodesFree",
    "imagefs.available",
    "imagefs.inodesFree",
}
HOST_PARAMETERS = {
    "K3S_INIT_SERVER",
    "K3S_NODE_NAME",
    "K3S_NODE_IP",
    "K3S_API_ADDRESS",
    "K3S_SYSTEM_RESERVED_MEMORY",
}


def local_helper(*functions: str) -> list[str]:
    script = f'source "{HELPER}"\n' + "\n".join(functions)
    result: subprocess.CompletedProcess[str] = run_process(
        ["bash", "-euo", "pipefail", "-c", script],
        env=dict(os.environ),
        check=True,
        capture_output=True,
        text=True,
    )
    return result.stdout.splitlines()


def is_audit_retention(arg: str) -> bool:
    return arg.startswith(AUDIT_RETENTION_PREFIX)


def without_audit_retention(args: list[str]) -> list[str]:
    return [arg for arg in args if not is_audit_retention(arg)]


def audit_retention(args: list[str]) -> dict[str, int]:
    pairs = (
        arg.removeprefix(AUDIT_RETENTION_PREFIX).split("=", 1)
        for arg in args
        if is_audit_retention(arg)
    )
    return {name: int(value) for name, value in pairs}


def load(name: str) -> dict[str, Any]:
    return yaml.safe_load((BAREMETAL / name).read_text())


class BaremetalK3sConfigTest(unittest.TestCase):
    files = sorted(path.name for path in BAREMETAL.glob("*.yaml"))

    def test_every_key_is_a_flag_of_the_pinned_k3s(self) -> None:
        (image,) = local_helper("platform_k3s_image")
        tag = image.split(":", 1)[1].split("@", 1)[0]
        known = set(
            re.findall(r"^\s+--([a-z0-9-]+)", (K3S / f"server-help-{tag}.txt").read_text(), re.M)
        )
        for name in self.files:
            for key in load(name):
                with self.subTest(file=name, key=key):
                    self.assertIn(key.removesuffix("+"), known)

    def test_shared_config_matches_the_local_server_flags(self) -> None:
        config = load("config.yaml")
        local = local_helper("platform_k3s_server_args")
        apiserver = [
            arg.split("=", 1)[1] for arg in local if arg.startswith("--kube-apiserver-arg=")
        ]
        self.assertEqual(
            without_audit_retention(config["kube-apiserver-arg"]),
            without_audit_retention(apiserver),
        )
        disabled = [arg.split("=", 1)[1] for arg in local if arg.startswith("--disable=")]
        self.assertEqual(disabled, ["traefik", "gateway-api-crd"])
        self.assertEqual(config["disable"], disabled)
        for flag in ("secrets-encryption", "protect-kernel-defaults"):
            with self.subTest(flag=flag):
                self.assertIn(f"--{flag}", local)
                self.assertIs(config[flag], True)

    def test_the_audit_log_keeps_its_days_at_the_documented_rate(self) -> None:
        retention = audit_retention(load("config.yaml")["kube-apiserver-arg"])
        kept_mb = retention["backup"] * retention["size"]
        self.assertGreaterEqual(kept_mb, retention["age"] * DOCUMENTED_AUDIT_MB_PER_DAY)

    def test_the_local_audit_log_is_bounded_by_size_and_claims_no_days(self) -> None:
        apiserver = [
            arg.removeprefix("--kube-apiserver-arg=")
            for arg in local_helper("platform_k3s_server_args")
        ]
        self.assertEqual(audit_retention(apiserver), {"backup": 3, "size": 100})

    def kubelet_args(self) -> dict[str, str]:
        return dict(arg.split("=", 1) for arg in load("config.yaml")["kubelet-arg"])

    def test_a_node_runs_out_of_pod_slots_before_pod_addresses(self) -> None:
        max_pods = int(self.kubelet_args()["max-pods"])
        self.assertGreater(max_pods, KUBELET_DEFAULT_MAX_PODS)
        self.assertLess(max_pods, NODE_POD_RANGE.num_addresses - 2)

    def test_eviction_names_every_signal_the_kubelet_would_default(self) -> None:
        thresholds = dict(
            entry.split("<", 1) for entry in self.kubelet_args()["eviction-hard"].split(",")
        )
        self.assertEqual(set(thresholds), EVICTION_SIGNALS)

    def test_images_are_collected_before_the_node_evicts_pods(self) -> None:
        args = self.kubelet_args()
        imagefs_free = int(re.search(r"imagefs\.available<(\d+)%", args["eviction-hard"])[1])
        self.assertLess(int(args["image-gc-high-threshold"]), 100 - imagefs_free)
        self.assertLess(int(args["image-gc-low-threshold"]), int(args["image-gc-high-threshold"]))

    def test_the_host_file_appends_its_kubelet_args(self) -> None:
        self.assertNotIn("kubelet-arg", load("host.yaml"))
        self.assertIn("kubelet-arg+", load("host.yaml"))

    def test_referenced_policy_files_ship_in_k3s(self) -> None:
        text = (BAREMETAL / "config.yaml").read_text()
        for path in re.findall(re.escape(CONFIG_MOUNT) + r"(\S+\.yaml)", text):
            with self.subTest(path=path):
                self.assertTrue((K3S / path).is_file())

    def test_only_the_first_server_initialises_etcd(self) -> None:
        self.assertIs(load("init.yaml")["cluster-init"], True)
        join = load("join.yaml")
        self.assertNotIn("cluster-init", join)
        self.assertTrue(join["server"].startswith("https://"))
        self.assertEqual(load("config.yaml")["token-file"], CONFIG_MOUNT + "token")

    def test_no_single_node_leader_election_tweaks(self) -> None:
        for name in self.files:
            with self.subTest(file=name):
                self.assertNotIn("leader-elect", (BAREMETAL / name).read_text())

    def test_placeholders_are_the_documented_host_parameters(self) -> None:
        found = {
            match
            for name in self.files
            for match in PLACEHOLDER.findall((BAREMETAL / name).read_text())
        }
        self.assertEqual(found, HOST_PARAMETERS)
        self.assertFalse(PLACEHOLDER.search((BAREMETAL / "config.yaml").read_text()))


if __name__ == "__main__":
    unittest.main()
