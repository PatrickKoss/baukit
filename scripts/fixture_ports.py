#!/usr/bin/env python3
"""Print the ports a generated product serves on localhost: API, operations and Keycloak.

`baukit new --port-offset` shifts them, so scripts that drive a fixture read them from its
compose.yaml instead of assuming the defaults. The traced API listens on the ports its local
config uses, so its settings name them. Keycloak prints as an empty field without auth.
"""

from __future__ import annotations

import argparse
import json
from dataclasses import dataclass
from pathlib import Path

from process_runner import run_process

KEYCLOAK_CONTAINER_PORT = 8080


@dataclass(frozen=True)
class FixturePorts:
    api: int
    ops: int
    keycloak: int | None


def published(service: dict, target: int) -> int | None:
    for port in service.get("ports") or []:
        if port.get("target") == target:
            return int(port["published"])
    return None


def setting(environment: dict, suffix: str) -> int:
    for key, value in environment.items():
        if key.endswith(suffix):
            return int(value)
    raise ValueError(f"trace-api in compose.yaml sets no *{suffix}")


def ports_from_config(config: dict) -> FixturePorts:
    services = config["services"]
    environment = services["trace-api"]["environment"]
    api = setting(environment, "__HTTP__PORT")
    ops = setting(environment, "__OPS__PORT")
    return FixturePorts(api, ops, published(services.get("keycloak", {}), KEYCLOAK_CONTAINER_PORT))


def fixture_ports(fixture: Path) -> FixturePorts:
    result = run_process(
        [
            "docker",
            "compose",
            "--file",
            str(fixture / "compose.yaml"),
            "--profile",
            "trace",
            "config",
            "--format",
            "json",
        ],
        capture_output=True,
        text=True,
        check=True,
    )
    return ports_from_config(json.loads(result.stdout))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path)
    ports = fixture_ports(parser.parse_args().fixture)
    print(ports.api, ports.ops, "" if ports.keycloak is None else ports.keycloak)


if __name__ == "__main__":
    main()
