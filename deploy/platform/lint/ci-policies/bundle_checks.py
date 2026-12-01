"""Cross-resource bundle checks (KL-3) over one rendered baukit-app release.

The policies in bundle/ pair objects of one render: a PDB for every replicated workload, an allow
NetworkPolicy for every workload, and Service and HPA selectors that hit a workload. They list the
siblings with CEL resource.List, which kyverno apply resolves only against a --context-file (KY-0).
The context therefore carries every object of a listed kind from the render, plus an empty
stand-in for each listed kind the render lacks, because resource.List errors on a kind with no
object. Stand-ins sit in namespace "", so a list in the release namespace never returns them.
Other kinds stay out of the context: the in-memory client fails on a custom kind whose CRD it
lacks, such as a Flagger Canary.
"""

from __future__ import annotations

import json
from collections.abc import Iterable
from pathlib import Path

BUNDLE_POLICIES = Path(__file__).resolve().parent / "bundle"
# plural: (apiVersion, kind), for every kind a bundle policy lists.
LISTED_KINDS = {
    "deployments": ("apps/v1", "Deployment"),
    "statefulsets": ("apps/v1", "StatefulSet"),
    "daemonsets": ("apps/v1", "DaemonSet"),
    "horizontalpodautoscalers": ("autoscaling/v2", "HorizontalPodAutoscaler"),
    "networkpolicies": ("networking.k8s.io/v1", "NetworkPolicy"),
    "poddisruptionbudgets": ("policy/v1", "PodDisruptionBudget"),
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


def apply_command(resources: Path, context_file: Path, crds: Path | None = None) -> list[str]:
    command = [
        "kyverno",
        "apply",
        str(BUNDLE_POLICIES),
        "--resource",
        str(resources),
        f"--context-file={context_file}",
        "--policy-report",
        "--output-format",
        "json",
    ]
    if crds is not None:
        command += ["--crd-paths", str(crds)]
    return command


def policy_names() -> list[str]:
    return sorted(path.stem for path in BUNDLE_POLICIES.glob("*.yaml"))
