#!/usr/bin/env python3
"""Renders deploy/gitops overlays and the baukit-app chart with their HelmRelease values.

Usage: scripts/check-deploy-values.py [--external-release] <product root> <baukit-app directory>
With --external-release, a product without overlays passes, and so does an overlay without a
baukit-app HelmRelease. The gate sets the flag for [gitops] released_by = "external".
Needs kustomize and helm on PATH. The product gate's deploy-values step runs it.
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

import yaml
from process_runner import run_process
from step_count import note

CHART_NAME = "baukit-app"
SKIPPED_OVERLAYS = {"base"}
WORKLOAD_KINDS = {"Deployment", "StatefulSet", "DaemonSet", "Job"}
ARGUMENT_COUNT = 3
EXTERNAL_RELEASE_FLAG = "--external-release"
SHARED_REDIS_URL_SUFFIX = "__RATE_LIMIT__REDIS_URL"
USAGE_EXIT = 2


class RenderError(Exception):
    pass


def output_of(command: list[str]) -> str:
    result = run_process(command, capture_output=True, text=True)
    if result.returncode != 0:
        raise RenderError(f"{' '.join(command[:2])} failed: {result.stderr.strip()}")
    return result.stdout


def documents_of(text: str) -> list[dict]:
    return [document for document in yaml.safe_load_all(text) if document]


def overlays(root: Path) -> list[Path]:
    gitops = root / "deploy" / "gitops"
    if not gitops.is_dir():
        return []
    return [
        directory
        for directory in sorted(gitops.iterdir())
        if directory.name not in SKIPPED_OVERLAYS
        and (directory / "kustomization.yaml").is_file()
        and yaml.safe_load((directory / "kustomization.yaml").read_text()).get("kind")
        != "Component"
    ]


def chart_of(release: dict) -> str:
    return release.get("spec", {}).get("chart", {}).get("spec", {}).get("chart", "")


def chart_releases(documents: list[dict]) -> list[dict]:
    return [
        document
        for document in documents
        if document.get("kind") == "HelmRelease" and Path(chart_of(document)).name == CHART_NAME
    ]


def pod_spec(document: dict) -> dict | None:
    if document.get("kind") not in WORKLOAD_KINDS:
        return None
    return document["spec"]["template"]["spec"]


def duplicate_env(documents: list[dict]) -> list[str]:
    errors = []
    for document in documents:
        spec = pod_spec(document)
        if spec is None:
            continue
        workload = f"{document['kind']} {document['metadata']['name']}"
        for container in spec.get("initContainers", []) + spec.get("containers", []):
            counts = Counter(entry["name"] for entry in container.get("env", []))
            for name, count in sorted(counts.items()):
                if count > 1:
                    errors.append(
                        f"{workload} container {container['name']} sets {name} {count} times; "
                        "server-side apply rejects duplicate env entries"
                    )
    return errors


def secret_keys(documents: list[dict]) -> dict[str, set[str]]:
    return {
        document["metadata"]["name"]: set(document.get("data") or {})
        | set(document.get("stringData") or {})
        for document in documents
        if document.get("kind") == "Secret"
    }


def provided_names(ref: dict, secrets: dict[str, set[str]]) -> set[str]:
    """The variable names one entry of config.existingSecretRefs gives the process."""
    keys = secrets.get(ref.get("name", ""), set())
    if "items" not in ref:
        return keys
    return {item["path"] for item in ref["items"] if item["key"] in keys}


def missing_shared_redis_url(release: dict, secrets: dict[str, set[str]]) -> list[str]:
    values = release.get("spec", {}).get("values", {})
    if values.get("backing", {}).get("redis", {}).get("mode") != "shared":
        return []
    entries = values.get("config", {}).get("existingSecretRefs", [])
    if any(
        name.endswith(SHARED_REDIS_URL_SUFFIX)
        for entry in entries
        for name in provided_names(entry, secrets)
    ):
        return []
    refs = [entry.get("name") for entry in entries]
    return [
        f"backing.redis.mode is shared, but no Secret in config.existingSecretRefs {refs} "
        f"renders a *{SHARED_REDIS_URL_SUFFIX} key; an overlay patch that lists "
        "existingSecretRefs in full drops the ref the redis-shared component appends"
    ]


def render_release(chart: Path, release: dict) -> list[dict]:
    namespace = release["metadata"].get("namespace", "default")
    name = release["spec"].get("releaseName", release["metadata"]["name"])
    with tempfile.NamedTemporaryFile("w", suffix=".yaml") as values:
        yaml.safe_dump(release["spec"].get("values", {}), values)
        values.flush()
        output_of(["helm", "lint", "--strict", str(chart), "-f", values.name])
        rendered = output_of(
            ["helm", "template", name, str(chart), "--namespace", namespace, "-f", values.name]
        )
    return documents_of(rendered)


def check_overlay(chart: Path, overlay: Path, external_release: bool) -> list[str]:
    try:
        documents = documents_of(output_of(["kustomize", "build", str(overlay)]))
        releases = chart_releases(documents)
        if not releases and not external_release:
            return [f"renders no HelmRelease of the {CHART_NAME} chart"]
        secrets = secret_keys(documents)
        return [
            f"HelmRelease {release['metadata']['name']}: {error}"
            for release in releases
            for error in missing_shared_redis_url(release, secrets)
            + duplicate_env(render_release(chart, release))
        ]
    except RenderError as error:
        return [str(error)]


def check(root: Path, chart: Path, external_release: bool) -> list[str]:
    found = overlays(root)
    if not found and not external_release:
        return ["deploy/gitops has no overlay with a kustomization.yaml"]
    return [
        f"{overlay.relative_to(root)}: {error}"
        for overlay in found
        for error in check_overlay(chart, overlay, external_release)
    ]


def deploy_count(found: list[Path], external_release: bool) -> str:
    if external_release and not found:
        return "empty another repository holds the release"
    return f"checked {len(found)} overlays"


def main(argv: list[str]) -> int:
    external_release = EXTERNAL_RELEASE_FLAG in argv
    argv = [argument for argument in argv if argument != EXTERNAL_RELEASE_FLAG]
    if len(argv) != ARGUMENT_COUNT:
        print(__doc__, file=sys.stderr)
        return USAGE_EXIT
    root, chart = Path(argv[1]).resolve(), Path(argv[2]).resolve()
    try:
        errors = check(root, chart, external_release)
    except (OSError, subprocess.SubprocessError, yaml.YAMLError) as error:
        errors = [str(error)]
    for error in errors:
        print(f"deploy values: {error}", file=sys.stderr)
    if not errors:
        note(deploy_count(overlays(root), external_release))
        print(f"deploy values: {len(overlays(root))} overlays render with {chart}")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
