from __future__ import annotations

import subprocess
import unittest
from pathlib import Path

import yaml
from helm_render import helm_template

CHART = Path(__file__).resolve().parent.parent / "deploy/chart/baukit-app"
API_URL = "https://api.example.com"
ISSUER = "https://identity.example.com/realms/example"
NGINX_CACHE = "/var/cache/nginx"


def render(*args: str) -> subprocess.CompletedProcess[str]:
    return helm_template(
        "helm",
        "template",
        "web-test",
        str(CHART),
        "-f",
        str(CHART / "tests/images-values.yaml"),
        "--set",
        "web.enabled=true",
        *args,
    )


def web_documents(*args: str) -> list[dict]:
    result = render("--set-string", f"web.runtime.API_URL={API_URL}", *args)
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    return [
        doc
        for doc in yaml.safe_load_all(result.stdout)
        if doc and doc["metadata"]["name"].startswith("web-test-baukit-app-web")
    ]


def web_pod(*args: str) -> dict:
    deployment = next(doc for doc in web_documents(*args) if doc["kind"] == "Deployment")
    return deployment["spec"]["template"]


def api_tmp_mount() -> dict:
    result = render("--set-string", f"web.runtime.API_URL={API_URL}")
    api = next(
        doc
        for doc in yaml.safe_load_all(result.stdout)
        if doc
        and doc["kind"] == "Deployment"
        and doc["metadata"]["name"] == "web-test-baukit-app-api"
    )
    mounts = api["spec"]["template"]["spec"]["containers"][0]["volumeMounts"]
    return next(mount for mount in mounts if mount["name"] == "tmp")


class WebChartTest(unittest.TestCase):
    def test_runtime_values_become_prefixed_env_vars(self) -> None:
        pod = web_pod("--set-string", f"web.runtime.OIDC_ISSUER={ISSUER}")
        self.assertEqual(
            pod["spec"]["containers"][0]["env"],
            [
                {"name": "BAUKIT_WEB_ENVIRONMENT", "value": "local"},
                {"name": "BAUKIT_WEB_API_URL", "value": API_URL},
                {"name": "BAUKIT_WEB_OIDC_ISSUER", "value": ISSUER},
            ],
        )

    def test_popup_sign_in_is_off_unless_the_release_sets_it(self) -> None:
        name = "BAUKIT_WEB_POPUP_SIGN_IN"
        env = web_pod()["spec"]["containers"][0]["env"]
        self.assertNotIn(name, [entry["name"] for entry in env])
        pod = web_pod("--set-string", "web.runtime.POPUP_SIGN_IN=true")
        self.assertIn({"name": name, "value": "true"}, pod["spec"]["containers"][0]["env"])

    def test_the_image_gets_the_deployment_environment(self) -> None:
        for environment in ["testing", "staging", "production"]:
            with self.subTest(environment=environment):
                pod = web_pod("--set", f"deploymentEnvironment={environment}")
                marker = {"name": "BAUKIT_WEB_ENVIRONMENT", "value": environment}
                self.assertIn(marker, pod["spec"]["containers"][0]["env"])

    def test_runtime_values_cannot_override_the_environment(self) -> None:
        result = render(
            "--set-string",
            f"web.runtime.API_URL={API_URL}",
            "--set-string",
            "web.runtime.ENVIRONMENT=testing",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("web.runtime.ENVIRONMENT is not a setting", result.stderr)

    def test_a_missing_api_url_fails_the_render(self) -> None:
        for settings in [[], ["--set-string", f"web.runtime.OIDC_ISSUER={ISSUER}"]]:
            with self.subTest(settings=settings):
                result = render(*settings)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("web.runtime.API_URL is required", result.stderr)

    def test_schema_rejects_bad_runtime_keys_and_empty_values(self) -> None:
        cases = {
            f"web.runtime.api_url={API_URL}": "invalid propertyName 'api_url'",
            f"web.runtime.1API={API_URL}": "invalid propertyName '1API'",
            f"web.runtime.API-URL={API_URL}": "invalid propertyName 'API-URL'",
            "web.runtime.POSTHOG_HOST=": "/web/runtime/POSTHOG_HOST': minLength",
        }
        for setting, message in cases.items():
            with self.subTest(setting=setting):
                result = render(
                    "--set-string", f"web.runtime.API_URL={API_URL}", "--set-string", setting
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)

    def test_the_removed_policy_value_is_refused(self) -> None:
        result = render(
            "--set-string",
            f"web.runtime.API_URL={API_URL}",
            "--set-string",
            "web.contentSecurityPolicy=default-src 'self'",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("contentSecurityPolicy", result.stderr)

    def test_the_image_owns_the_nginx_config(self) -> None:
        documents = web_documents("--set", "web.route.enabled=true")
        self.assertEqual(
            {doc["kind"] for doc in documents},
            {"Deployment", "Service", "HTTPRoute", "NetworkPolicy"},
        )
        pod = next(doc for doc in documents if doc["kind"] == "Deployment")["spec"]["template"]
        self.assertNotIn("checksum/config", pod["metadata"].get("annotations", {}))
        self.assertFalse([volume for volume in pod["spec"]["volumes"] if "configMap" in volume])
        mounts = pod["spec"]["containers"][0]["volumeMounts"]
        self.assertFalse([mount for mount in mounts if mount["mountPath"].startswith("/etc/nginx")])

    def test_only_tmp_and_the_nginx_cache_are_writable(self) -> None:
        spec = web_pod()["spec"]
        container = spec["containers"][0]
        self.assertIs(container["securityContext"]["readOnlyRootFilesystem"], True)
        self.assertEqual(container["securityContext"]["capabilities"], {"drop": ["ALL"]})
        mounts = {mount["name"]: mount["mountPath"] for mount in container["volumeMounts"]}
        # The web pod mounts the chart's shared tmp volume where every other process does.
        self.assertEqual(mounts, {"tmp": api_tmp_mount()["mountPath"], "cache": NGINX_CACHE})
        volumes = {volume["name"]: volume for volume in spec["volumes"]}
        self.assertEqual(set(volumes), set(mounts))
        for name in mounts:
            self.assertIn("sizeLimit", volumes[name]["emptyDir"], name)

    def test_startup_and_readiness_use_healthz(self) -> None:
        container = web_pod()["spec"]["containers"][0]
        for probe in ["startupProbe", "readinessProbe"]:
            with self.subTest(probe=probe):
                self.assertEqual(container[probe]["httpGet"], {"path": "/healthz", "port": "http"})

    def test_liveness_only_checks_the_port(self) -> None:
        liveness = web_pod()["spec"]["containers"][0]["livenessProbe"]
        self.assertEqual(liveness["tcpSocket"], {"port": "http"})
        self.assertNotIn("httpGet", liveness)


if __name__ == "__main__":
    unittest.main()
