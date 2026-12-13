from __future__ import annotations

import unittest

from test_flux_tenancy import PLATFORM, by_kind, rendered

INSTANCE = PLATFORM / "e2e" / "tests" / "redis-tls" / "instance"
TLS_CONTAINERS = ("redis", "sentinel", "acl-reload")
ADDRESS_FLAG = "--redis.addr="


class RedisTlsComponentTest(unittest.TestCase):
    def setUp(self) -> None:
        docs = rendered(INSTANCE)
        self.pod = by_kind(docs, "StatefulSet")[0]["spec"]["template"]["spec"]
        self.certificate = by_kind(docs, "Certificate")[0]["spec"]
        self.containers = {container["name"]: container for container in self.pod["containers"]}

    def test_the_kubelet_updates_the_mounted_certificate_in_place(self) -> None:
        volume = next(volume for volume in self.pod["volumes"] if volume["name"] == "tls")
        self.assertEqual(volume["secret"]["secretName"], self.certificate["secretName"])
        for name in TLS_CONTAINERS:
            mounts = [m for m in self.containers[name]["volumeMounts"] if m["name"] == "tls"]
            self.assertEqual(len(mounts), 1, name)
            self.assertNotIn("subPath", mounts[0], name)

    def test_the_exporter_finds_its_password_under_the_address_it_scrapes(self) -> None:
        address = next(
            arg.removeprefix(ADDRESS_FLAG)
            for arg in self.containers["redis-exporter"]["args"]
            if arg.startswith(ADDRESS_FLAG)
        )
        init = next(c for c in self.pod["initContainers"] if c["name"] == "exporter-password")
        uri = next(e["value"] for e in init["env"] if e["name"] == "REDIS_EXPORTER_URI")
        self.assertEqual(uri.replace("monitor@", ""), address)

    def test_the_server_certificate_names_no_acl_user(self) -> None:
        self.assertNotIn("commonName", self.certificate)
        self.assertIn("server auth", self.certificate["usages"])


if __name__ == "__main__":
    unittest.main()
