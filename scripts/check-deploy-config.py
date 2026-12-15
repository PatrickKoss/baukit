#!/usr/bin/env python3
"""Loads the configuration of every process of every deploy/gitops overlay, without a cluster.

Usage: scripts/check-deploy-config.py [--external-release] <product root> <baukit-app directory>
       <directory of the product binaries>

Renders each overlay like check-deploy-values.py. Then it starts the binary of each container that
gets <PREFIX>_ENVIRONMENT with --check-config, the container's environment and placeholder secrets.
The binary loads its configuration and exits. It fails on a key that nothing reads, on a missing
setting and on an invalid value.

Secrets get a placeholder that fits the name of the key. When a product needs another format, it
names the value in deploy/config-check.toml:

    [placeholders]
    MYAPP__PUSH__SENDER = "mailto:placeholder@example.com"

Needs kustomize and helm on PATH. The product gate's deploy-config step runs it.
"""

from __future__ import annotations

import base64
import importlib.util
import re
import subprocess
import sys
import tempfile
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from types import ModuleType

import yaml
from process_runner import run_process
from step_count import note

VALUES_CHECK = Path(__file__).resolve().parent / "check-deploy-values.py"
EXTERNAL_RELEASE_FLAG = "--external-release"
CHECK_CONFIG_FLAG = "--check-config"
PLACEHOLDER_FILE = Path("deploy/config-check.toml")
PROCESS_LABEL = "baukit.dev/process"
ENVIRONMENT_NAME = re.compile(r"(?P<prefix>[A-Z][A-Z0-9_]*)_ENVIRONMENT")
# The web image's entrypoint reads it. It is not a product binary.
WEB_PREFIX = "BAUKIT_WEB"
UNFILLED = "REPLACE_ME"
ARGUMENT_COUNT = 3
NO_PROCESS = (
    "renders no container with <PREFIX>_ENVIRONMENT; "
    "its HelmRelease has to install the baukit-app chart"
)
USAGE_EXIT = 2
TIMEOUT_SECONDS = 30
# 32 bytes in base64, so it also passes as a key and as a long enough secret.
DEFAULT_PLACEHOLDER = base64.b64encode(b"placeholder".ljust(32, b"-")).decode()
PLACEHOLDERS = (
    ("REDIS_URL", "redis://redis.example:6379"),
    ("DATABASE__URL", "postgres://placeholder:placeholder@postgres.example:5432/placeholder"),
    (
        "DATABASE__LISTEN_URL",
        "postgres://placeholder:placeholder@postgres.example:5432/placeholder",
    ),
    ("URL", "https://placeholder.example"),
    ("URI", "https://placeholder.example"),
    ("ISSUER", "https://placeholder.example"),
    ("ENDPOINT", "https://placeholder.example"),
    ("ORIGIN", "https://placeholder.example"),
    ("KEYRING", f"1:{DEFAULT_PLACEHOLDER}"),
)


class ConfigCheckError(Exception):
    pass


def load_values_check() -> ModuleType:
    spec = importlib.util.spec_from_file_location("check_deploy_values", VALUES_CHECK)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {VALUES_CHECK}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


deploy_values = load_values_check()


@dataclass(frozen=True)
class Sources:
    """Names of the keys that the rendered Secrets hold, the ConfigMaps, and the placeholders."""

    secrets: dict[str, set[str]]
    config_maps: dict[str, dict[str, str]]
    placeholders: dict[str, str]

    def placeholder(self, name: str) -> str:
        if name in self.placeholders:
            return self.placeholders[name]
        return next(
            (value for suffix, value in PLACEHOLDERS if name.endswith(suffix)),
            DEFAULT_PLACEHOLDER,
        )


@dataclass(frozen=True)
class Process:
    workload: str
    prefix: str
    command: list[str]
    variables: dict[str, str]
    secret_files: list[str]
    unseen_secrets: list[str] = field(default_factory=list)


def pod_template(document: dict) -> dict | None:
    spec = document.get("spec") or {}
    if document.get("kind") == "CronJob":
        spec = spec["jobTemplate"]["spec"]
    template = spec.get("template")
    if isinstance(template, dict) and "containers" in (template.get("spec") or {}):
        return template
    return None


def config_maps(documents: list[dict]) -> dict[str, dict[str, str]]:
    return {
        document["metadata"]["name"]: document.get("data") or {}
        for document in documents
        if document.get("kind") == "ConfigMap"
    }


def product_prefix(container: dict) -> str | None:
    for entry in container.get("env") or []:
        match = ENVIRONMENT_NAME.fullmatch(entry["name"])
        if match and match["prefix"] != WEB_PREFIX and "__" not in match["prefix"]:
            return match["prefix"]
    return None


def referenced_value(entry: dict, sources: Sources) -> str | None:
    """The value of an entry with `valueFrom`, or None when an optional source is absent."""
    name, source = entry["name"], entry["valueFrom"]
    if ref := source.get("secretKeyRef"):
        keys = sources.secrets.get(ref["name"])
        if keys is None or ref["key"] in keys:
            return sources.placeholder(name)
        kind = "Secret"
    elif ref := source.get("configMapKeyRef"):
        data = sources.config_maps.get(ref["name"], {})
        if ref["key"] in data:
            return str(data[ref["key"]])
        kind = "ConfigMap"
    else:
        return "1" if "resourceFieldRef" in source else "placeholder"
    if ref.get("optional"):
        return None
    raise ConfigCheckError(f"{name} reads key {ref['key']} that {kind} {ref['name']} lacks")


def variables_of(container: dict, sources: Sources) -> dict[str, str]:
    variables: dict[str, str] = {}
    for source in container.get("envFrom") or []:
        if ref := source.get("secretRef"):
            keys = sources.secrets.get(ref["name"], set())
            variables.update({key: sources.placeholder(key) for key in keys})
        elif ref := source.get("configMapRef"):
            variables.update(sources.config_maps.get(ref["name"], {}))
    for entry in container.get("env") or []:
        if "valueFrom" in entry:
            value = referenced_value(entry, sources)
            if value is not None:
                variables[entry["name"]] = value
            continue
        value = str(entry.get("value", ""))
        variables[entry["name"]] = (
            sources.placeholder(entry["name"])
            if value == UNFILLED
            else value.replace(UNFILLED, "placeholder")
        )
    return variables


def secret_sources(volume: dict) -> list[dict]:
    """The Secrets of a volume, each with `name` and maybe `items` and `optional`."""
    if secret := volume.get("secret"):
        return [{**secret, "name": secret["secretName"]}]
    projected = volume.get("projected") or {}
    return [source["secret"] for source in projected.get("sources") or [] if "secret" in source]


def secrets_volume(spec: dict, container: dict, directory: str | None) -> dict:
    mounts = {
        mount["mountPath"].rstrip("/"): mount["name"]
        for mount in container.get("volumeMounts") or []
    }
    name = mounts.get((directory or "").rstrip("/"))
    return next((volume for volume in spec.get("volumes") or [] if volume["name"] == name), {})


def files_of(secret: dict, sources: Sources) -> list[str]:
    keys = sources.secrets.get(secret["name"])
    items = secret.get("items")
    if items is None:
        return sorted(keys or ())
    files = []
    for item in items:
        if keys is None or item["key"] in keys:
            files.append(item["path"])
        elif not secret.get("optional"):
            raise ConfigCheckError(
                f"{item['path']} reads key {item['key']} that Secret {secret['name']} lacks"
            )
    return files


def unseen_secrets(container: dict, mounted: list[dict], sources: Sources) -> list[str]:
    """Secrets that another object creates, so the overlay does not show their keys."""
    taken_whole = [secret["name"] for secret in mounted if "items" not in secret] + [
        source["secretRef"]["name"]
        for source in container.get("envFrom") or []
        if "secretRef" in source
    ]
    return sorted({name for name in taken_whole if name not in sources.secrets})


def process_of(document: dict, template: dict, container: dict, sources: Sources) -> Process | None:
    prefix = product_prefix(container)
    if prefix is None:
        return None
    labels = template.get("metadata", {}).get("labels") or {}
    command = container.get("command") or [labels.get(PROCESS_LABEL, container["name"])]
    variables = variables_of(container, sources)
    directory = variables.pop(f"{prefix}_SECRETS_DIR", None)
    mounted = secret_sources(secrets_volume(template["spec"], container, directory))
    return Process(
        workload=f"{document['kind']} {document['metadata']['name']} container {container['name']}",
        prefix=prefix,
        command=[Path(command[0]).name, *command[1:], *(container.get("args") or [])],
        variables=variables,
        secret_files=[name for secret in mounted for name in files_of(secret, sources)],
        unseen_secrets=unseen_secrets(container, mounted, sources),
    )


def load_failure(process: Process, binaries: Path, sources: Sources) -> str | None:
    """Starts the binary in an empty directory, so no local file or .env reaches it."""
    binary = binaries / process.command[0]
    if not binary.is_file():
        return f"no binary {process.command[0]} in {binaries}"
    with tempfile.TemporaryDirectory() as directory:
        secrets = Path(directory) / "secrets"
        secrets.mkdir()
        for name in process.secret_files:
            (secrets / name).write_text(sources.placeholder(name), encoding="utf-8")
        variables = dict(process.variables)
        if process.secret_files:
            variables[f"{process.prefix}_SECRETS_DIR"] = str(secrets)
        try:
            result = run_process(
                [str(binary), *process.command[1:], CHECK_CONFIG_FLAG],
                capture_output=True,
                text=True,
                cwd=directory,
                env=variables,
                timeout=TIMEOUT_SECONDS,
            )
        except subprocess.TimeoutExpired:
            return (
                f"{process.command[0]} still runs after {TIMEOUT_SECONDS} s; "
                f"it has to exit after loading its configuration when it gets {CHECK_CONFIG_FLAG}"
            )
    if result.returncode == 0:
        return None
    note = "".join(
        f"\nThe overlay does not render Secret {name}, so this check does not know its keys. "
        "List them as items of the Secret reference."
        for name in process.unseen_secrets
    )
    return f"{process.command[0]} {CHECK_CONFIG_FLAG} failed: {result.stderr.strip()}{note}"


def check_containers(documents: list[dict], binaries: Path, sources: Sources) -> tuple[int, list]:
    checked, errors = 0, []
    for document in documents:
        template = pod_template(document)
        if template is None:
            continue
        spec = template["spec"]
        for container in (spec.get("initContainers") or []) + spec["containers"]:
            workload = f"{document['kind']} {document['metadata']['name']}"
            try:
                process = process_of(document, template, container, sources)
            except ConfigCheckError as error:
                errors.append(f"{workload} container {container['name']}: {error}")
                continue
            if process is None:
                continue
            checked += 1
            if failure := load_failure(process, binaries, sources):
                errors.append(f"{process.workload}: {failure}")
    return checked, errors


def check_overlay(
    chart: Path,
    overlay: Path,
    binaries: Path,
    placeholders: dict[str, str],
    external_release: bool,
) -> tuple[int, list[str]]:
    try:
        documents = deploy_values.documents_of(
            deploy_values.output_of(["kustomize", "build", str(overlay)])
        )
        for release in deploy_values.chart_releases(documents):
            documents = documents + deploy_values.render_release(chart, release)
    except deploy_values.RenderError as error:
        return 0, [str(error)]
    release_expected = bool(deploy_values.helm_releases(documents)) or not external_release
    sources = Sources(
        secrets=deploy_values.secret_keys(documents),
        config_maps=config_maps(documents),
        placeholders=placeholders,
    )
    checked, errors = check_containers(documents, binaries, sources)
    if checked == 0 and not errors and release_expected:
        errors = [NO_PROCESS + deploy_values.other_charts(documents)]
    return checked, errors


def product_placeholders(root: Path) -> dict[str, str]:
    file = root / PLACEHOLDER_FILE
    if not file.is_file():
        return {}
    return tomllib.loads(file.read_text(encoding="utf-8")).get("placeholders", {})


def check(root: Path, chart: Path, binaries: Path, external_release: bool) -> tuple[int, list[str]]:
    total, errors = 0, []
    placeholders = product_placeholders(root)
    overlays = deploy_values.overlays(root)
    for overlay in overlays:
        checked, failures = check_overlay(chart, overlay, binaries, placeholders, external_release)
        total += checked
        errors += [f"{overlay.relative_to(root)}: {failure}" for failure in failures]
    if not overlays and not external_release:
        errors.append("deploy/gitops has no overlay")
    return total, errors


def process_count(total: int) -> str:
    if total == 0:
        return "empty another repository holds the release"
    return f"checked {total} processes"


def main(argv: list[str]) -> int:
    external_release = EXTERNAL_RELEASE_FLAG in argv
    arguments = [argument for argument in argv[1:] if argument != EXTERNAL_RELEASE_FLAG]
    if len(arguments) != ARGUMENT_COUNT:
        print(__doc__, file=sys.stderr)
        return USAGE_EXIT
    root, chart, binaries = (Path(argument).resolve() for argument in arguments)
    try:
        total, errors = check(root, chart, binaries, external_release)
    except (OSError, subprocess.SubprocessError, yaml.YAMLError, tomllib.TOMLDecodeError) as error:
        total, errors = 0, [str(error)]
    for error in errors:
        print(f"deploy config: {error}", file=sys.stderr)
    if not errors:
        note(process_count(total))
        loaded = f"{total} processes load the configuration of their overlay"
        print(f"deploy config: {loaded if total else deploy_values.EXTERNAL_RELEASE}")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
