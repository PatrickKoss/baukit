import shutil
import unittest
from pathlib import Path

import helm_yaml

OVERLAYS = Path(__file__).resolve().parent.parent / "overlays"
KUSTOMIZE = shutil.which("kustomize")
PV_FILL_ALERTS = {"KubePersistentVolumeFillingUp", "KubePersistentVolumeInodesFillingUp"}
HOST_LOAD_ALERTS = {
    "NodeCPUHighUsage",
    "NodeDiskIOSaturation",
    "NodeMemoryMajorPagesFaults",
    "NodeSystemSaturation",
}
HOST_EXHAUSTION_ALERTS = {
    "NodeFilesystemAlmostOutOfSpace",
    "NodeFilesystemSpaceFillingUp",
    "NodeMemoryHighUtilization",
}


def disabled_default_rules(overlay: str) -> set[str]:
    output = helm_yaml.process_runner.run_process(
        [KUSTOMIZE, "build", str(OVERLAYS / overlay / "components/observability")],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    documents = helm_yaml.parse_documents(helm_yaml.split_documents(output))
    release = next(
        doc
        for doc in documents
        if doc
        and doc["kind"] == "HelmRelease"
        and doc["metadata"]["name"] == "kube-prometheus-stack"
    )
    disabled = release["spec"]["values"].get("defaultRules", {}).get("disabled", {})
    return {name for name, off in disabled.items() if off}


@unittest.skipUnless(KUSTOMIZE, "kustomize is not installed")
class LocalHostAlertsTest(unittest.TestCase):
    def test_local_path_overlay_disables_pv_fill_alerts(self):
        self.assertLessEqual(PV_FILL_ALERTS, disabled_default_rules("local"))

    def test_csi_overlays_keep_pv_fill_alerts(self):
        for overlay in ("hetzner", "baremetal"):
            with self.subTest(overlay=overlay):
                self.assertFalse(PV_FILL_ALERTS & disabled_default_rules(overlay))

    def test_local_overlay_disables_host_load_alerts_only(self):
        disabled = disabled_default_rules("local")
        self.assertLessEqual(HOST_LOAD_ALERTS, disabled)
        self.assertFalse(HOST_EXHAUSTION_ALERTS & disabled)

    def test_server_overlays_keep_host_load_alerts(self):
        for overlay in ("hetzner", "baremetal"):
            with self.subTest(overlay=overlay):
                self.assertFalse(HOST_LOAD_ALERTS & disabled_default_rules(overlay))


if __name__ == "__main__":
    unittest.main()
