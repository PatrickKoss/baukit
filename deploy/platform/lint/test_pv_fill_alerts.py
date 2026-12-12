import shutil
import unittest
from pathlib import Path

import helm_yaml

OVERLAYS = Path(__file__).resolve().parent.parent / "overlays"
KUSTOMIZE = shutil.which("kustomize")
PV_FILL_ALERTS = {"KubePersistentVolumeFillingUp", "KubePersistentVolumeInodesFillingUp"}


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
class PvFillAlertsTest(unittest.TestCase):
    def test_local_path_overlay_disables_pv_fill_alerts(self):
        self.assertLessEqual(PV_FILL_ALERTS, disabled_default_rules("local"))

    def test_csi_overlays_keep_pv_fill_alerts(self):
        for overlay in ("hetzner", "baremetal"):
            with self.subTest(overlay=overlay):
                self.assertFalse(PV_FILL_ALERTS & disabled_default_rules(overlay))


if __name__ == "__main__":
    unittest.main()
