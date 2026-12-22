from __future__ import annotations

import io
import unittest
from contextlib import redirect_stdout
from unittest.mock import patch

import fixture_ports
from fixture_ports import FixturePorts, ports_from_config

KEYCLOAK = {"ports": [{"target": 8080, "published": "8181"}]}


def config(keycloak: dict | None) -> dict:
    """The traced API listens on 8000 and 9000, and trace-net publishes them on 8180 and 9190."""
    services: dict = {
        "trace-api": {
            "network_mode": "service:trace-net",
            "environment": {"APP__HTTP__PORT": "8000", "APP__OPS__PORT": "9000"},
        },
        "trace-net": {
            "ports": [
                {"target": 8000, "published": "8180"},
                {"target": 9000, "published": "9190"},
            ]
        },
    }
    if keycloak is not None:
        services["keycloak"] = keycloak
    return {"services": services}


class FixturePortsTest(unittest.TestCase):
    def test_ports_are_the_published_ones(self) -> None:
        self.assertEqual(ports_from_config(config(KEYCLOAK)), FixturePorts(8180, 9190, 8181))

    def test_the_command_also_prints_the_port_inside_the_network(self) -> None:
        with (
            patch.object(fixture_ports, "compose_config", return_value=config(KEYCLOAK)),
            patch("sys.argv", ["fixture_ports.py", "product"]),
            redirect_stdout(io.StringIO()) as printed,
        ):
            fixture_ports.main()
        self.assertEqual(printed.getvalue(), "8180 9190 8000 8181\n")

    def test_product_without_auth_has_no_keycloak_port(self) -> None:
        self.assertEqual(ports_from_config(config(None)), FixturePorts(8180, 9190, None))

    def test_missing_api_port_fails(self) -> None:
        with self.assertRaises(ValueError):
            ports_from_config({"services": {"trace-api": {"environment": {}}}})

    def test_an_unpublished_api_port_fails(self) -> None:
        unpublished = config(None)
        unpublished["services"]["trace-net"]["ports"] = []
        with self.assertRaisesRegex(ValueError, "trace-net"):
            ports_from_config(unpublished)


if __name__ == "__main__":
    unittest.main()
