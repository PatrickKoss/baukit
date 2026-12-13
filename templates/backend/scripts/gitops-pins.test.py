#!/usr/bin/env python3

import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).resolve().with_name("gitops-pins.py")
SPEC = importlib.util.spec_from_file_location("gitops_pins", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
pins = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(pins)

TAG = "0123456789ab"
DIGEST = "a" * 64
OTHER_DIGEST = "b" * 64
RELEASE = """spec:
  values:
    api:
      image:
        tag: "000000000000" # api image
    migration:
      image:
        tag: "000000000000" # migrate image
"""


class GitopsPinsTest(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        self.release = self.root / "release.yaml"
        self.release.write_text(RELEASE, encoding="utf-8")

    def tearDown(self) -> None:
        self.directory.cleanup()

    def test_set_replaces_every_named_pin(self) -> None:
        pins.main(
            [
                "set",
                str(self.release),
                f"api={TAG}@sha256:{DIGEST}",
                f"migrate={TAG}@sha256:{OTHER_DIGEST}",
            ]
        )
        self.assertEqual(
            pins.read_pins(self.release),
            {"api": f"{TAG}@sha256:{DIGEST}", "migrate": f"{TAG}@sha256:{OTHER_DIGEST}"},
        )
        self.assertEqual(pins.shared_tag(self.release), TAG)

    def test_set_rejects_a_missing_or_unknown_image(self) -> None:
        with self.assertRaises(SystemExit):
            pins.main(["set", str(self.release), f"api={TAG}@sha256:{DIGEST}"])
        with self.assertRaises(SystemExit):
            pins.main(
                [
                    "set",
                    str(self.release),
                    f"api={TAG}@sha256:{DIGEST}",
                    f"worker={TAG}@sha256:{DIGEST}",
                ]
            )

    def test_set_rejects_a_pin_without_digest(self) -> None:
        with self.assertRaises(SystemExit):
            pins.main(["set", str(self.release), f"api={TAG}", f"migrate={TAG}"])

    def test_copy_refuses_placeholders_and_copies_pins(self) -> None:
        target = self.root / "production.yaml"
        target.write_text(RELEASE, encoding="utf-8")
        with self.assertRaises(SystemExit):
            pins.main(["copy", str(self.release), str(target)])
        pins.main(
            [
                "set",
                str(self.release),
                f"api={TAG}@sha256:{DIGEST}",
                f"migrate={TAG}@sha256:{DIGEST}",
            ]
        )
        pins.main(["copy", str(self.release), str(target)])
        self.assertEqual(
            target.read_text(encoding="utf-8"), self.release.read_text(encoding="utf-8")
        )

    def test_tag_rejects_mixed_tags(self) -> None:
        pins.main(
            [
                "set",
                str(self.release),
                f"api={TAG}@sha256:{DIGEST}",
                f"migrate=ba9876543210@sha256:{DIGEST}",
            ]
        )
        with self.assertRaises(SystemExit):
            pins.shared_tag(self.release)

    def test_check_encrypted_lists_plain_secret_files(self) -> None:
        (self.root / "plain.enc.yaml").write_text(
            "stringData:\n  KEY: REPLACE_ME\n", encoding="utf-8"
        )
        (self.root / "sealed.enc.yaml").write_text(
            "stringData: {}\nsops:\n  version: 3\n", encoding="utf-8"
        )
        self.assertEqual(pins.unencrypted_files(self.root), [self.root / "plain.enc.yaml"])
        with self.assertRaises(SystemExit):
            pins.main(["check-encrypted", str(self.root)])


ENVIRONMENT = """spec:
  values:
    api:
      env:
        # Placeholder: the issuer. The API refuses REPLACE_ME.
        - name: APP__AUTH__ISSUER
          value: REPLACE_ME
        - name: APP__AUTH__AUDIENCE
          value: app-production
    web:
      runtime:
        API_URL: https://app.example.com
        CLERK_PUBLISHABLE_KEY: REPLACE_ME
"""
FILLED_ENVIRONMENT = ENVIRONMENT.replace(
    "value: REPLACE_ME", "value: https://clerk.example.com"
).replace("KEY: REPLACE_ME", "KEY: pk_live_abc")
SECRETS = """apiVersion: v1
kind: Secret
stringData:
  APP__DATABASE__URL: postgres://app@db/app
---
kind: Secret
metadata:
  name: app-data-keys
stringData:
  current: REPLACE_ME
  previous: REPLACE_ME
"""
KUSTOMIZATION = """components:
  # Redis is dedicated.
  - backing/redis-dedicated
resources:
  - runtime-secret.enc.yaml
patches:
  - path: environment.yaml
"""
UNLISTED = "spec:\n  backup:\n    destinationPath: s3://REPLACE_ME/app\n"
LISTED = 'auth: \'{"auths":{"ghcr.io":{"auth":"REPLACE_ME"}}}\'\n'


class PlaceholderTest(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.overlay = Path(self.directory.name) / "production"
        for relative, text in {
            "kustomization.yaml": KUSTOMIZATION,
            "environment.yaml": ENVIRONMENT,
            "runtime-secret.enc.yaml": SECRETS,
            "backing/redis-dedicated/redis.yaml": LISTED,
            "backing/postgres-dedicated/postgres.yaml": UNLISTED,
        }.items():
            path = self.overlay / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")

    def tearDown(self) -> None:
        self.directory.cleanup()

    def test_each_placeholder_is_named_by_file_line_and_key(self) -> None:
        environment = self.overlay / "environment.yaml"
        secrets = self.overlay / "runtime-secret.enc.yaml"
        redis = self.overlay / "backing/redis-dedicated/redis.yaml"
        self.assertEqual(
            pins.placeholder_keys(environment),
            [(7, "APP__AUTH__ISSUER"), (13, "CLERK_PUBLISHABLE_KEY")],
        )
        self.assertEqual(pins.placeholder_keys(secrets), [(10, "current"), (11, "previous")])
        self.assertEqual(pins.placeholder_keys(redis), [(1, "auth")])
        with self.assertRaises(SystemExit) as refused:
            pins.main(["check-placeholders", str(self.overlay)])
        message = str(refused.exception.code)
        self.assertIn(f"{environment}:7 APP__AUTH__ISSUER", message)
        self.assertIn(f"{environment}:13 CLERK_PUBLISHABLE_KEY", message)
        self.assertIn(f"{secrets}:10 current", message)
        self.assertIn(f"{secrets}:11 previous", message)
        self.assertIn(f"{redis}:1 auth", message)
        self.assertNotIn("postgres", message)

    def test_a_filled_overlay_passes_and_unlisted_components_are_ignored(self) -> None:
        (self.overlay / "environment.yaml").write_text(FILLED_ENVIRONMENT, encoding="utf-8")
        (self.overlay / "runtime-secret.enc.yaml").write_text(
            SECRETS.replace("REPLACE_ME", "1:a2V5"), encoding="utf-8"
        )
        (self.overlay / "backing/redis-dedicated/redis.yaml").write_text(
            "auth: none\n", encoding="utf-8"
        )
        self.assertIsNone(pins.main(["check-placeholders", str(self.overlay)]))

    def test_only_listed_components_count(self) -> None:
        self.assertEqual(
            pins.listed_components(self.overlay / "kustomization.yaml"),
            ["backing/redis-dedicated"],
        )
        empty = self.overlay / "empty.yaml"
        empty.write_text("components: []\npatches:\n  - path: x.yaml\n", encoding="utf-8")
        self.assertEqual(pins.listed_components(empty), [])


if __name__ == "__main__":
    unittest.main()
