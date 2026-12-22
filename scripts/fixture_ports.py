#!/usr/bin/env python3
"""Print the ports of a generated product: API, operations, API inside trace-net, and Keycloak.

`baukit new --port-offset` and `[ports]` in baukit.toml move them, so scripts that drive a fixture
read them from its compose.yaml. All but the third are the ports on localhost. Services that share
the network of `trace-net` reach the API on the third, the one it listens on. Keycloak prints as an
empty field without auth.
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


def listening_ports(config: dict) -> tuple[int, int]:
    """The ports of the API and operations listeners inside the network of the traced API."""
    environment = config["services"]["trace-api"]["environment"]
    return setting(environment, "__HTTP__PORT"), setting(environment, "__OPS__PORT")


def ports_from_config(config: dict) -> FixturePorts:
    services = config["services"]
    owner = services["trace-api"].get("network_mode", "").removeprefix("service:") or "trace-api"
    api, ops = (published(services[owner], port) for port in listening_ports(config))
    if api is None or ops is None:
        raise ValueError(f"{owner} in compose.yaml does not publish both ports of trace-api")
    return FixturePorts(api, ops, published(services.get("keycloak", {}), KEYCLOAK_CONTAINER_PORT))


def compose_config(fixture: Path) -> dict:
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
    return json.loads(result.stdout)


def fixture_ports(fixture: Path) -> FixturePorts:
    return ports_from_config(compose_config(fixture))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path)
    config = compose_config(parser.parse_args().fixture)
    ports = ports_from_config(config)
    api_inside, _ = listening_ports(config)
    print(ports.api, ports.ops, api_inside, "" if ports.keycloak is None else ports.keycloak)


if __name__ == "__main__":
    main()
