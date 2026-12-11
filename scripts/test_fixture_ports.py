from __future__ import annotations

import unittest

from fixture_ports import FixturePorts, ports_from_config


def config(keycloak: dict | None) -> dict:
    services: dict = {
        "trace-api": {"environment": {"APP__HTTP__PORT": "8180", "APP__OPS__PORT": "9190"}}
    }
    if keycloak is not None:
        services["keycloak"] = keycloak
    return {"services": services}


class FixturePortsTest(unittest.TestCase):
    def test_ports_come_from_the_traced_api_and_keycloak(self) -> None:
        keycloak = {"ports": [{"target": 8080, "published": "8181"}]}
        self.assertEqual(ports_from_config(config(keycloak)), FixturePorts(8180, 9190, 8181))

    def test_product_without_auth_has_no_keycloak_port(self) -> None:
        self.assertEqual(ports_from_config(config(None)), FixturePorts(8180, 9190, None))

    def test_missing_api_port_fails(self) -> None:
        with self.assertRaises(ValueError):
            ports_from_config({"services": {"trace-api": {"environment": {}}}})


if __name__ == "__main__":
    unittest.main()
