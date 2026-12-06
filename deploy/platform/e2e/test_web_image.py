import importlib.util
import json
import os
import re
import tempfile
import unittest
from pathlib import Path

import yaml

E2E = Path(__file__).resolve().parent
REPO = E2E.parent.parent.parent
WEB = E2E / "web"
RUNTIME_SCRIPT = WEB / "40-runtime-config.sh"
NGINX_IMAGE = re.compile(r"(?m)^ARG NGINX_IMAGE=(\S+)$")
SPEC = importlib.util.spec_from_file_location("process_runner", REPO / "scripts/process_runner.py")
assert SPEC is not None and SPEC.loader is not None
process_runner = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(process_runner)


def run_runtime_script(api_url):
    with tempfile.TemporaryDirectory() as tmp:
        env = {"PATH": os.environ["PATH"], "TMPDIR": tmp}
        if api_url is not None:
            env["BAUKIT_WEB_API_URL"] = api_url
        result = process_runner.run_process(
            ["sh", str(RUNTIME_SCRIPT)], env=env, capture_output=True, text=True, check=False
        )
        written = Path(tmp) / "baukit-web/runtime-config.json"
        return result, written.read_text() if written.exists() else None


class RuntimeScriptTests(unittest.TestCase):
    def test_an_http_url_becomes_the_runtime_config(self):
        for url in ["https://echo-ingress.localhost", "http://api.e2e.svc:8080"]:
            with self.subTest(url=url):
                result, written = run_runtime_script(url)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(written), {"apiUrl": url})

    def test_a_missing_or_unsafe_url_stops_the_container(self):
        for url in [
            None,
            "",
            "echo-ingress.localhost",
            "ftp://x",
            'https://a"b',
            "https://a\\b",
            "https://a b",
        ]:
            with self.subTest(url=url):
                result, written = run_runtime_script(url)
                self.assertEqual(result.returncode, 1)
                self.assertIn("BAUKIT_WEB_API_URL", result.stderr)
                self.assertIsNone(written)


class ImageTests(unittest.TestCase):
    def test_the_web_image_uses_the_digest_pinned_echo_base(self):
        web = NGINX_IMAGE.search((WEB / "Dockerfile").read_text())
        echo = NGINX_IMAGE.search((E2E / "echo/Dockerfile").read_text())
        self.assertIsNotNone(web)
        self.assertEqual(web.group(1), echo.group(1))
        self.assertRegex(web.group(1), r"@sha256:[0-9a-f]{64}$")

    def test_nginx_serves_health_and_the_file_the_script_writes(self):
        conf = (WEB / "default.conf").read_text()
        self.assertIn("listen 8080;", conf)
        self.assertRegex(conf, r'location = /healthz \{[^}]*return 200 "ok\\n";')
        self.assertRegex(
            conf,
            r"location = /runtime-config.json \{[^}]*alias /tmp/baukit-web/runtime-config.json;",
        )
        self.assertIn("runtime_dir=${TMPDIR:-/tmp}/baukit-web", RUNTIME_SCRIPT.read_text())


class IngressSuiteWebTests(unittest.TestCase):
    def test_the_ingress_suite_deploys_the_web_component(self):
        rendered = process_runner.run_process(
            [
                "helm",
                "template",
                "echo",
                str(REPO / "deploy/chart/baukit-app"),
                "--values",
                str(E2E / "tests/ingress/values.yaml"),
            ],
            capture_output=True,
            text=True,
            check=True,
        ).stdout
        documents = {
            (doc["kind"], doc["metadata"]["name"]): doc
            for doc in yaml.safe_load_all(rendered)
            if doc
        }
        for kind in ["Service", "HTTPRoute", "NetworkPolicy"]:
            name = "echo-web-ingress" if kind == "NetworkPolicy" else "echo-web"
            self.assertIn((kind, name), documents)
        container = documents["Deployment", "echo-web"]["spec"]["template"]["spec"]["containers"][0]
        self.assertEqual(container["image"], "localhost/baukit-e2e/web:local")
        self.assertEqual(
            container["env"],
            [
                {"name": "BAUKIT_WEB_ENVIRONMENT", "value": "local"},
                {"name": "BAUKIT_WEB_API_URL", "value": "https://echo-ingress.localhost"},
            ],
        )
        self.assertIs(container["securityContext"]["readOnlyRootFilesystem"], True)
        self.assertIn("web_image=localhost/baukit-e2e/web:local", (E2E / "run.sh").read_text())


if __name__ == "__main__":
    unittest.main()
