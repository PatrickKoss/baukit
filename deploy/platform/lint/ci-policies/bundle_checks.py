"""Cross-resource bundle checks (KL-3) over one rendered baukit-app release.

The policies in bundle/ pair objects of one render: a PDB for every replicated workload, an allow
NetworkPolicy for every workload, Service and HPA selectors that hit a workload, and a backup for
stored data. They list the siblings with CEL resource.List, which kyverno apply resolves only
against a --context-file (KY-0). The context therefore carries every object of a listed kind from
the render, plus an empty stand-in for each listed kind the render lacks, because resource.List
errors on a kind with no object. Stand-ins sit in namespace "", so a list in the release namespace
never returns them. Other kinds stay out of the context: the in-memory client fails on a custom
kind whose CRD it lacks, such as a Flagger Canary.
"""

from __future__ import annotations

import json
from collections.abc import Iterable
from pathlib import Path

BUNDLE_POLICIES = Path(__file__).resolve().parent / "bundle"
BACKUP_POLICY = BUNDLE_POLICIES / "bundle-backup.yaml"
# The kinds bundle-backup.yaml matches. A render without one skips its kyverno run.
STORING_KINDS = {
    "Bucket",
    "BucketClaim",
    "Cluster",
    "ObjectBucketClaim",
    "PersistentVolumeClaim",
    "StatefulSet",
}
# The in-memory client needs the CRD of a listed custom kind. These have no schema, and a rendered
# CRD of the same name replaces them.
CNPG_CRDS = Path(__file__).resolve().parent / "cnpg-crds.yaml"
# plural: (apiVersion, kind), for every kind a bundle policy lists.
LISTED_KINDS = {
    "clusters": ("postgresql.cnpg.io/v1", "Cluster"),
    "cronjobs": ("batch/v1", "CronJob"),
    "deployments": ("apps/v1", "Deployment"),
    "statefulsets": ("apps/v1", "StatefulSet"),
    "daemonsets": ("apps/v1", "DaemonSet"),
    "horizontalpodautoscalers": ("autoscaling/v2", "HorizontalPodAutoscaler"),
    "networkpolicies": ("networking.k8s.io/v1", "NetworkPolicy"),
    "poddisruptionbudgets": ("policy/v1", "PodDisruptionBudget"),
    "scheduledbackups": ("postgresql.cnpg.io/v1", "ScheduledBackup"),
}
STAND_IN_NAME = "baukit-empty-list"


def stand_ins(objects: Iterable[dict]) -> list[dict]:
    present = {obj.get("kind") for obj in objects}
    return [
        {
            "apiVersion": api_version,
            "kind": kind,
            "metadata": {"name": STAND_IN_NAME, "namespace": ""},
            "spec": {},
        }
        for api_version, kind in LISTED_KINDS.values()
        if kind not in present
    ]


def context(objects: list[dict]) -> dict:
    kinds = {kind for _, kind in LISTED_KINDS.values()}
    listed = [obj for obj in objects if obj.get("kind") in kinds]
    return {
        "apiVersion": "cli.kyverno.io/v1alpha1",
        "kind": "Context",
        "metadata": {"name": "bundle"},
        "spec": {"resources": [*listed, *stand_ins(listed)]},
    }


def write_context(objects: list[dict], path: Path) -> Path:
    path.write_text(json.dumps(context(objects), sort_keys=True))
    return path


def apply_command(
    resources: Path, context_file: Path, crds: Path, policies: Path = BUNDLE_POLICIES
) -> list[str]:
    return [
        "kyverno",
        "apply",
        str(policies),
        "--resource",
        str(resources),
        f"--context-file={context_file}",
        "--policy-report",
        "--output-format",
        "json",
        "--crd-paths",
        str(crds),
    ]


def policy_names() -> list[str]:
    return sorted(path.stem for path in BUNDLE_POLICIES.glob("*.yaml"))
