from __future__ import annotations

import base64
import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import textwrap
import unittest
import unittest.mock
from pathlib import Path

import test_check_deploy_values as fixtures
from process_runner import run_process

CHECK_PATH = Path(__file__).resolve().parent / "check-deploy-config.py"
SPEC = importlib.util.spec_from_file_location("check_deploy_config", CHECK_PATH)
assert SPEC is not None and SPEC.loader is not None
check = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = check
SPEC.loader.exec_module(check)

# Stands in for a product binary. It records what it got, fails on a key that holds TYPO and
# without a database URL, like a process that requires one.
BINARY = """\
#!{python}
import json, os, sys
from pathlib import Path

secrets = os.environ.get("DEMO_SECRETS_DIR")
files = {{path.name: path.read_text() for path in Path(secrets).iterdir()}} if secrets else {{}}
seen = {{"arguments": sys.argv[1:], "environment": dict(os.environ), "files": files,
        "directory": os.listdir(".")}}
Path(__file__ + ".json").write_text(json.dumps(seen))
keys = {{**os.environ, **files}}
if typos := [key for key in keys if "TYPO" in key]:
    sys.exit("the configuration reads no such key: " + ", ".join(typos))
if "DEMO__DATABASE__URL" not in keys:
    sys.exit("database.url: must be set outside local")
"""

RUNTIME_SECRET = """\
apiVersion: v1
kind: Secret
metadata:
  name: demo-runtime
stringData:
  DEMO__DATABASE__URL: the-real-password
  DEMO__PUSH__SENDER: the-real-password
"""

SECRET_FILES = """\
    config:
      secretDelivery: files
      existingSecretRefs:
        - name: demo-runtime
"""

PURGE = """\
apiVersion: batch/v1
kind: CronJob
metadata:
  name: demo-purge
spec:
  jobTemplate:
    spec:
      template:
        spec:
          initContainers:
            - name: wait
              command: [/bin/sh, -c, "true"]
          containers:
            - name: purge
              command: [/app/purge, --once]
              env:
                - {name: DEMO_ENVIRONMENT, value: testing}
                - {name: DEMO__AUTH__ISSUER, value: REPLACE_ME}
                - name: DEMO__DATABASE__URL
                  valueFrom: {secretKeyRef: {name: demo-runtime, key: DEMO__DATABASE__URL}}
"""


class Product:
    def __init__(self, directory: str, environment: str = fixtures.ENVIRONMENT) -> None:
        self.root = fixtures.product(Path(directory) / "product", environment + SECRET_FILES)
        self.binaries = Path(directory) / "bin"
        self.binaries.mkdir()
        for name in ("api", "worker", "migrate"):
            self.binary(name)
        base = self.root / "deploy/gitops/base/helmrelease.yaml"
        base.write_text(base.read_text().replace("-api}", "-api}\n      command: [/app/api]"))
        self.add("secret.yaml", RUNTIME_SECRET)

    def binary(self, name: str, text: str = BINARY) -> None:
        path = self.binaries / name
        path.write_text(textwrap.dedent(text).format(python=sys.executable))
        path.chmod(0o755)

    def add(self, name: str, text: str) -> None:
        overlay = self.root / "deploy/gitops/testing"
        (overlay / name).write_text(text)
        kustomization = overlay / "kustomization.yaml"
        kustomization.write_text(
            kustomization.read_text().replace("  - ../base\n", f"  - ../base\n  - {name}\n")
        )

    def seen(self, binary: str) -> dict:
        return json.loads((self.binaries / f"{binary}.json").read_text())

    def check(self, *flags: str) -> tuple[int, str]:
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), contextlib.redirect_stdout(io.StringIO()):
            status = check.main(
                [
                    "check-deploy-config.py",
                    *flags,
                    str(self.root),
                    str(fixtures.CHART),
                    str(self.binaries),
                ]
            )
        return status, stderr.getvalue()


class DeployConfigTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = directory.name

    def test_the_script_runs_on_its_own(self) -> None:
        result = run_process(
            [sys.executable, str(CHECK_PATH)], capture_output=True, text=True, check=False
        )
        self.assertEqual(result.returncode, check.USAGE_EXIT, result.stderr)
        self.assertNotIn("Traceback", result.stderr)

    def test_every_process_gets_the_environment_of_its_container(self) -> None:
        product = Product(self.directory)
        product.add("purge.yaml", PURGE)
        product.binary("purge")

        self.assertEqual(product.check(), (0, ""))
        for name in ("api", "worker", "migrate"):
            seen = product.seen(name)
            self.assertEqual(seen["arguments"], ["--check-config"])
            self.assertEqual(seen["environment"]["DEMO_ENVIRONMENT"], "testing")
            self.assertEqual(seen["directory"], ["secrets"])
        self.assertIn("DEMO__RATE_LIMIT__REDIS_URL", product.seen("api")["environment"])
        self.assertNotIn("DEMO__RATE_LIMIT__REDIS_URL", product.seen("migrate")["environment"])
        purge = product.seen("purge")
        self.assertEqual(purge["arguments"], ["--once", "--check-config"])
        self.assertEqual(purge["environment"]["DEMO__AUTH__ISSUER"], "https://placeholder.example")

    def test_secrets_arrive_as_placeholders(self) -> None:
        product = Product(self.directory)
        fixtures.write(
            product.root / "deploy/config-check.toml",
            '[placeholders]\nDEMO__PUSH__SENDER = "mailto:placeholder@example.com"\n',
        )
        self.assertEqual(product.check(), (0, ""))
        files = product.seen("api")["files"]
        self.assertEqual(files["DEMO__PUSH__SENDER"], "mailto:placeholder@example.com")
        self.assertTrue(files["DEMO__DATABASE__URL"].startswith("postgres://"))
        self.assertNotIn("the-real-password", json.dumps(product.seen("api")))

    def test_a_keyring_gets_a_placeholder_in_version_key_form(self) -> None:
        sources = check.Sources(secrets={}, config_maps={}, placeholders={})
        version, key = sources.placeholder("DEMO__CREDENTIAL_VAULT__KEYRING").split(":")
        self.assertEqual(version, "1")
        self.assertEqual(len(base64.b64decode(key, validate=True)), 32)

    def test_a_key_only_one_process_rejects_names_that_process(self) -> None:
        worker = "    worker:\n      image: {tag: 1.0.0}\n"
        environment = fixtures.ENVIRONMENT.replace(
            worker, worker + "      env:\n        - {name: DEMO__TYPO, value: hidden}\n"
        )
        status, stderr = Product(self.directory, environment).check()
        self.assertEqual(status, 1)
        self.assertEqual(stderr.count("deploy config:"), 1)
        self.assertIn("deploy/gitops/testing: Deployment demo-baukit-app-worker", stderr)
        self.assertIn("DEMO__TYPO", stderr)
        self.assertNotIn("hidden", stderr)

    def test_a_secret_the_overlay_does_not_render_is_named(self) -> None:
        product = Product(self.directory)
        secret = product.root / "deploy/gitops/testing/secret.yaml"
        secret.write_text(RUNTIME_SECRET.replace("demo-runtime", "other"))
        status, stderr = product.check()
        self.assertEqual(status, 1)
        self.assertIn("database.url: must be set outside local", stderr)
        self.assertIn("does not render Secret demo-runtime", stderr)

    def test_a_reference_to_a_key_the_secret_lacks_fails(self) -> None:
        product = Product(self.directory)
        product.binary("purge")
        product.add("purge.yaml", PURGE.replace("key: DEMO__DATABASE__URL", "key: url"))
        status, stderr = product.check()
        self.assertEqual(status, 1)
        self.assertIn("reads key url that Secret demo-runtime lacks", stderr)

    def test_a_binary_that_ignores_the_flag_fails(self) -> None:
        product = Product(self.directory)
        product.binary("worker", "#!{python}\nimport time\ntime.sleep(60)\n")
        with unittest.mock.patch.object(check, "TIMEOUT_SECONDS", 1):
            status, stderr = product.check()
        self.assertEqual(status, 1)
        self.assertIn("worker still runs after 1 s", stderr)

    def test_a_missing_binary_fails(self) -> None:
        product = Product(self.directory)
        (product.binaries / "migrate").unlink()
        status, stderr = product.check()
        self.assertEqual(status, 1)
        self.assertIn("no binary migrate", stderr)

    def test_the_gate_learns_how_many_processes_were_checked(self) -> None:
        product = Product(self.directory)
        counts = Path(self.directory) / "counts"
        with unittest.mock.patch.dict("os.environ", {"BAUKIT_GATE_COUNTS": str(counts)}):
            self.assertEqual(product.check(), (0, ""))
            (product.root / "deploy/gitops/testing/kustomization.yaml").unlink()
            self.assertEqual(product.check("--external-release"), (0, ""))
        self.assertEqual(
            counts.read_text().splitlines(),
            ["checked 3 processes", "empty another repository holds the release"],
        )

    def test_a_product_without_overlays_passes_only_with_an_external_release(self) -> None:
        product = Product(self.directory)
        (product.root / "deploy/gitops/testing/kustomization.yaml").unlink()
        self.assertEqual(product.check("--external-release"), (0, ""))
        status, stderr = product.check()
        self.assertEqual(status, 1)
        self.assertIn("deploy/gitops has no overlay", stderr)

    def test_an_overlay_without_a_process_fails_beside_one_that_runs_some(self) -> None:
        product = Product(self.directory)
        production = product.root / "deploy/gitops/production"
        production.mkdir()
        (production / "kustomization.yaml").write_text("resources: [config.yaml]\n")
        (production / "config.yaml").write_text(
            "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: demo}\n"
        )
        status, stderr = product.check()
        self.assertEqual(status, 1)
        self.assertIn("deploy/gitops/production: renders no container", stderr)
        self.assertNotIn("testing", stderr)

    def test_a_release_with_a_chart_ref_is_checked_also_with_an_external_release(self) -> None:
        environment = fixtures.ENVIRONMENT.replace(
            "    worker:\n", "    worker:\n      env: [{name: DEMO__TYPO, value: hidden}]\n"
        )
        product = Product(self.directory, environment)
        fixtures.use_chart_ref(product.root)
        status, stderr = product.check("--external-release")
        self.assertEqual(status, 1)
        self.assertIn("DEMO__TYPO", stderr)

    def test_a_release_without_a_process_fails_also_with_an_external_release(self) -> None:
        product = Product(self.directory)
        fixtures.use_chart_ref(product.root, "oci://registry.example/umbrella")
        status, stderr = product.check("--external-release")
        self.assertEqual(status, 1)
        self.assertIn("HelmRelease demo installs oci://registry.example/umbrella", stderr)


if __name__ == "__main__":
    unittest.main()
