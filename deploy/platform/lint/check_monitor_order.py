#!/usr/bin/env python3
"""Fail when a Flux Kustomization applies Prometheus Operator objects before their CRDs exist.

A Kustomization whose bases render a ServiceMonitor, PodMonitor or PrometheusRule (in validate.sh's
rendered output) must depend, directly or through dependsOn, on the Kustomization that composes
observability-stack, which installs those CRDs. observability-stack itself must not render one as a
plain object: Flux dry-runs it before its HelmRelease installs the CRDs. Paths resolve through
flux_sources, so a consumer passes --source-root for its own GitRepository.
"""

from __future__ import annotations

import argparse
import re
import sys
from collections.abc import Mapping
from pathlib import Path

import helm_yaml
from check_exclusive_bases import PLATFORM, composed_bases
from flux_sources import SourceError, add_source_root_argument, kustomization_dirs

CRD_BASE = "observability-stack"
MONITOR_KIND = re.compile(r"^kind: (ServiceMonitor|PodMonitor|PrometheusRule)\s*$", re.M)
FLUX_KUSTOMIZATION = "kustomize.toolkit.fluxcd.io/"
FLUX_OCI_REPOSITORY = "source.toolkit.fluxcd.io/"
PROMETHEUS_CRD_CHART = "/kube-prometheus-stack"
PROMETHEUS_CRD_PATH = "/charts/crds/crds"


def monitor_bases(rendered: Path, bases: set[str]) -> set[str]:
    found = set()
    for file in rendered.glob("*.yaml"):
        if not MONITOR_KIND.search(file.read_text()):
            continue
        base = rendered_base(file.stem, bases)
        if base:
            found.add(base)
    return found


def crd_base_monitors(rendered: Path) -> list[str]:
    plain = rendered / f"base-{CRD_BASE}.yaml"
    if not plain.is_file():
        return []
    return [
        f"{plain}: {CRD_BASE} renders a {kind} but installs its CRD in the same apply; "
        "move it to observability-monitors"
        for kind in sorted(set(MONITOR_KIND.findall(plain.read_text())))
    ]


def rendered_base(stem: str, bases: set[str]) -> str | None:
    for prefix in ("base-", "chart-"):
        if stem.startswith(prefix):
            name = stem.removeprefix(prefix)
            matches = [base for base in bases if name == base or name.startswith(f"{base}-")]
            return max(matches, key=len, default=None)
    return None


def kustomizations(reconciliation: Path) -> dict[str, dict]:
    text = reconciliation.read_text()
    documents = helm_yaml.parse_documents(helm_yaml.split_documents(text))
    return {
        doc["metadata"]["name"]: doc["spec"]
        for doc in documents
        if doc.get("kind") == "Kustomization" and FLUX_KUSTOMIZATION in doc.get("apiVersion", "")
    }


def reaches(name: str, targets: set[str], specs: dict[str, dict]) -> bool:
    pending, seen = [name], set()
    while pending:
        current = pending.pop()
        if current in seen:
            continue
        seen.add(current)
        for dependency in specs.get(current, {}).get("dependsOn", []):
            if dependency["name"] in targets:
                return True
            pending.append(dependency["name"])
    return False


def installs_monitoring_crds(path: Path) -> bool:
    """True when the directory extracts kube-prometheus-stack CRDs via an OCIRepository."""
    if not path.is_dir():
        return False
    extracted_sources: set[str] = set()
    ks_sources: list[tuple[str, str]] = []
    for yaml_file in sorted(path.glob("*.yaml")):
        for doc in helm_yaml.parse_documents(helm_yaml.split_documents(yaml_file.read_text())):
            api_version = doc.get("apiVersion", "")
            kind = doc.get("kind")
            spec = doc.get("spec") or {}
            if kind == "OCIRepository" and FLUX_OCI_REPOSITORY in api_version:
                url = str(spec.get("url", ""))
                layer = spec.get("layerSelector") or {}
                if url.endswith(PROMETHEUS_CRD_CHART) and layer.get("operation") == "extract":
                    extracted_sources.add(doc.get("metadata", {}).get("name", ""))
            elif kind == "Kustomization" and FLUX_KUSTOMIZATION in api_version:
                ref = spec.get("sourceRef") or {}
                if ref.get("kind") == "OCIRepository":
                    ks_sources.append((str(ref.get("name", "")), str(spec.get("path", ""))))
    return any(
        source_name in extracted_sources and ks_path.endswith(PROMETHEUS_CRD_PATH)
        for source_name, ks_path in ks_sources
    )


def violations(
    reconciliation: Path,
    monitors: set[str],
    platform: Path = PLATFORM,
    roots: Mapping[str, Path] | None = None,
) -> list[str]:
    specs = kustomizations(reconciliation)
    try:
        paths = kustomization_dirs(specs, roots or {}, platform)
    except SourceError as error:
        return [f"{reconciliation}: {error}"]
    bases = {name: composed_bases(path, platform) for name, path in paths.items()}
    providers = {
        name
        for name, composed in bases.items()
        if CRD_BASE in composed or installs_monitoring_crds(paths[name])
    }
    return [
        f"{reconciliation}: {name} renders Prometheus Operator objects but does not depend on "
        f"{' or '.join(sorted(providers)) or f'a Kustomization composing {CRD_BASE}'}"
        for name, composed in sorted(bases.items())
        if composed & monitors and name not in providers and not reaches(name, providers, specs)
    ]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rendered", type=Path, required=True)
    parser.add_argument("reconciliations", nargs="+", type=Path)
    add_source_root_argument(parser)
    args = parser.parse_args(argv)
    roots = dict(args.source_roots)
    platform_bases = {path.parent.name for path in PLATFORM.glob("*/kustomization.yaml")}
    monitors = monitor_bases(args.rendered, platform_bases)
    found = crd_base_monitors(args.rendered) + [
        m for file in args.reconciliations for m in violations(file, monitors, PLATFORM, roots)
    ]
    for message in found:
        print(f"ERROR: {message}", file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
