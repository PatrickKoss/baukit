from __future__ import annotations

import copy
import importlib.util
import io
import sys
import unittest
from pathlib import Path
from unittest import mock

CHECK_PATH = Path(__file__).resolve().parent / "check-gitops-fixture.py"
SPEC = importlib.util.spec_from_file_location("check_gitops_fixture", CHECK_PATH)
assert SPEC is not None and SPEC.loader is not None
check = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = check
SPEC.loader.exec_module(check)

DOMAIN = "lab.example.com"
ISSUER = "https://identity.example.com/realms/lab"
TLS = {"domains": [{"main": DOMAIN, "sans": [f"*.{DOMAIN}"]}]}


def manifest(web: bool = True, auth: str | None = "oidc") -> dict:
    capabilities: dict = {"web": web}
    if auth:
        capabilities["auth"] = auth
    return {"app": {"name": "demo"}, "gitops": {"domain": DOMAIN}, "capabilities": capabilities}


def web_route(host: str = "demo-web-testing.lab.example.com") -> dict:
    return {
        "metadata": {"name": "demo-web"},
        "spec": {
            "routes": [{"match": f"Host(`{host}`)", "services": [{"name": "demo-web"}]}],
            "tls": TLS,
        },
    }


VALUES = {
    "api": {
        "env": [
            {"name": "DEMO__AUTH__ISSUER", "value": ISSUER},
            {"name": "DEMO__AUTH__AUDIENCE", "value": "demo-testing"},
            {"name": "DEMO__AUTH__BROWSER_SESSION__CLIENT_ID", "value": "demo-testing"},
        ]
    },
    "backing": {"redis": {"mode": "dedicated"}},
}
WEB_ENV = [
    {"name": "BAUKIT_WEB_API_URL", "value": "https://demo-testing.lab.example.com"},
    {"name": "BAUKIT_WEB_OIDC_ISSUER", "value": ISSUER},
    {"name": "BAUKIT_WEB_OIDC_CLIENT_ID", "value": "demo-testing"},
    {"name": "BAUKIT_WEB_OIDC_AUDIENCE", "value": "demo-testing"},
]
API_URL_ONLY = WEB_ENV[:1]
WEB_ORIGIN = "https://demo-web-testing.lab.example.com"
CORS_ENV = [{"name": "DEMO__HTTP__CORS_ALLOWED_ORIGINS", "value": f'["{WEB_ORIGIN}"]'}]
SESSION_ENV = [
    *CORS_ENV,
    {"name": "DEMO__AUTH__BROWSER_SESSION__ENABLED", "value": "true"},
    {"name": "DEMO__AUTH__BROWSER_SESSION__REDIRECT_URIS", "value": f'["{WEB_ORIGIN}/"]'},
    {"name": "DEMO__AUTH__BROWSER_SESSION__POST_LOGOUT_REDIRECT_URI", "value": f"{WEB_ORIGIN}/"},
    {
        "name": "DEMO__AUTH__BROWSER_SESSION__PUBLIC_API_ORIGIN",
        "value": "https://demo-testing.lab.example.com",
    },
    {
        "name": "DEMO__AUTH__BROWSER_SESSION__CREDENTIAL_KEYS",
        "valueFrom": {"secretKeyRef": {"name": "demo-browser-session", "key": "keys"}},
    },
]
SESSION_SECRET = {
    "kind": "Secret",
    "metadata": {"name": "demo-browser-session"},
    "stringData": {"keys": "REPLACE_ME"},
}


def deployment(name: str, env: list[dict]) -> dict:
    return {
        "kind": "Deployment",
        "metadata": {"name": name},
        "spec": {"template": {"spec": {"containers": [{"name": name, "env": env}]}}},
    }


def web_deployment(env: list[dict]) -> dict:
    return deployment("demo-web", env)


def with_value(env: list[dict], name: str, value: str) -> list[dict]:
    return [dict(item, value=value) if item["name"] == name else item for item in env]


class CheckWebTest(unittest.TestCase):
    def run_check(self, product: dict, routes: dict, rendered: list[dict]) -> list[str]:
        return check.check_web(routes, VALUES, rendered, product, "testing")

    def test_a_web_product_with_route_and_runtime_env_passes(self) -> None:
        routes = {"demo-web": web_route()}
        self.assertEqual(self.run_check(manifest(), routes, [web_deployment(WEB_ENV)]), [])

    def test_a_product_without_web_deploys_none(self) -> None:
        self.assertEqual(self.run_check(manifest(web=False), {}, []), [])
        errors = self.run_check(manifest(web=False), {"demo-web": web_route()}, [])
        self.assertEqual(errors, ["testing: deploys a web app without capabilities.web"])

    def test_a_missing_route_or_deployment_fails(self) -> None:
        for routes, rendered in [({}, [web_deployment(WEB_ENV)]), ({"demo-web": web_route()}, [])]:
            with self.subTest(routes=list(routes), rendered=len(rendered)):
                errors = self.run_check(manifest(), routes, rendered)
                self.assertEqual(len(errors), 1)
                self.assertIn("web route or Deployment is missing", errors[0])

    def test_the_web_route_must_use_the_web_host_of_the_environment(self) -> None:
        routes = {"demo-web": web_route("demo-testing.lab.example.com")}
        errors = self.run_check(manifest(), routes, [web_deployment(WEB_ENV)])
        self.assertEqual(
            errors, ["testing: demo-web route matches Host(`demo-testing.lab.example.com`)"]
        )

    def test_the_oidc_runtime_env_must_match_the_api(self) -> None:
        cases = [
            with_value(WEB_ENV, "BAUKIT_WEB_API_URL", "https://demo.lab.example.com"),
            with_value(WEB_ENV, "BAUKIT_WEB_OIDC_ISSUER", "https://other.example.com/realms/x"),
            with_value(WEB_ENV, "BAUKIT_WEB_OIDC_CLIENT_ID", "demo-web"),
            with_value(WEB_ENV, "BAUKIT_WEB_OIDC_AUDIENCE", "demo-production"),
            WEB_ENV[:2],
            API_URL_ONLY,
            [],
        ]
        for env in cases:
            with self.subTest(env=env):
                errors = self.run_check(
                    manifest(), {"demo-web": web_route()}, [web_deployment(copy.deepcopy(env))]
                )
                self.assertEqual(len(errors), 1)
                self.assertIn("testing: web env is", errors[0])

    def test_vendor_flavors_need_their_key_and_no_oidc_values(self) -> None:
        routes = {"demo-web": web_route()}
        cases = [
            ("clerk", "CLERK_PUBLISHABLE_KEY", "pk_test_Y2xlcmsuZXhhbXBsZS5jb20k", "sk_test_abc"),
            ("workos", "WORKOS_CLIENT_ID", "client_01HXYZ", "client_"),
        ]
        for auth, name, real, malformed in cases:
            with self.subTest(auth=auth):
                product = manifest(auth=auth)
                key = {"name": f"BAUKIT_WEB_{name}", "value": "REPLACE_ME"}
                for value in ["REPLACE_ME", real]:
                    passing = [web_deployment([*API_URL_ONLY, dict(key, value=value)])]
                    self.assertEqual(self.run_check(product, routes, passing), [], value)
                failing = [
                    API_URL_ONLY,
                    [*API_URL_ONLY, dict(key, value="")],
                    [*API_URL_ONLY, dict(key, value=malformed)],
                    [*API_URL_ONLY, dict(key, value="replace-me")],
                    WEB_ENV,
                ]
                for env in failing:
                    errors = self.run_check(product, routes, [web_deployment(env)])
                    self.assertEqual(len(errors), 1, env)

    def test_a_product_without_auth_passes_only_the_api_url(self) -> None:
        routes = {"demo-web": web_route()}
        product = manifest(auth=None)
        self.assertEqual(self.run_check(product, routes, [web_deployment(API_URL_ONLY)]), [])
        self.assertEqual(len(self.run_check(product, routes, [web_deployment(WEB_ENV)])), 1)


class ProductionPlaceholderTest(unittest.TestCase):
    def test_production_lists_each_runtime_value_left_as_the_placeholder(self) -> None:
        values = {
            "web": {
                "runtime": {
                    "API_URL": "https://demo.lab.example.com",
                    "WORKOS_CLIENT_ID": "REPLACE_ME",
                    "CLERK_PUBLISHABLE_KEY": "REPLACE_ME",
                }
            }
        }
        self.assertEqual(
            check.production_placeholders(values, "production"),
            [
                "production: web.runtime.CLERK_PUBLISHABLE_KEY is still REPLACE_ME",
                "production: web.runtime.WORKOS_CLIENT_ID is still REPLACE_ME",
            ],
        )

    def test_filled_values_testing_and_products_without_web_pass(self) -> None:
        filled = {"web": {"runtime": {"CLERK_PUBLISHABLE_KEY": "pk_live_Y2xlcmsuZXhhbXBsZS5jb20k"}}}
        placeholder = {"web": {"runtime": {"CLERK_PUBLISHABLE_KEY": "REPLACE_ME"}}}
        self.assertEqual(check.production_placeholders(filled, "production"), [])
        self.assertEqual(check.production_placeholders({}, "production"), [])
        self.assertEqual(check.production_placeholders(placeholder, "testing"), [])


class MainTest(unittest.TestCase):
    PLACEHOLDER = "production: web.runtime.WORKOS_CLIENT_ID is still REPLACE_ME"

    def run_main(self, *arguments: str) -> tuple[int, str, str]:
        found = {"testing": ([], []), "production": ([], [self.PLACEHOLDER])}
        manifest = '[app]\nname = "demo"\n'
        with (
            mock.patch.object(check, "check_environment", lambda _r, _m, env: found[env]),
            mock.patch.object(Path, "read_text", return_value=manifest),
            mock.patch("sys.stdout", new_callable=io.StringIO) as stdout,
            mock.patch("sys.stderr", new_callable=io.StringIO) as stderr,
        ):
            code = check.main(["product", *arguments])
        return code, stdout.getvalue(), stderr.getvalue()

    def test_a_fresh_fixture_lists_production_placeholders_and_passes(self) -> None:
        code, stdout, stderr = self.run_main()
        self.assertEqual(code, 0)
        self.assertEqual(stdout, f"gitops fixture: placeholder left, {self.PLACEHOLDER}\n")
        self.assertEqual(stderr, "")

    def test_deployable_fails_on_a_production_placeholder(self) -> None:
        code, stdout, stderr = self.run_main("--deployable")
        self.assertEqual(code, 1)
        self.assertEqual(stdout, "")
        self.assertEqual(stderr, f"gitops fixture: {self.PLACEHOLDER}\n")


class CheckApiOriginsTest(unittest.TestCase):
    def run_check(
        self,
        product: dict,
        api_env: list[dict],
        values: dict = VALUES,
        documents: list[dict] | None = None,
    ) -> list[str]:
        documents = [SESSION_SECRET] if documents is None else documents
        rendered = [deployment("demo-api", api_env)]
        return check.check_api_origins(documents, values, rendered, product, "testing")

    def test_an_oidc_web_product_trusts_its_web_origin_for_browser_sessions(self) -> None:
        self.assertEqual(self.run_check(manifest(), SESSION_ENV), [])

    def test_each_browser_session_origin_must_be_the_web_origin_of_the_environment(self) -> None:
        production = "https://demo-web.lab.example.com"
        cases = {
            "HTTP__CORS_ALLOWED_ORIGINS": f'["{production}"]',
            "AUTH__BROWSER_SESSION__REDIRECT_URIS": f'["{production}/"]',
            "AUTH__BROWSER_SESSION__POST_LOGOUT_REDIRECT_URI": "http://localhost:5173/",
            "AUTH__BROWSER_SESSION__PUBLIC_API_ORIGIN": "https://demo.lab.example.com",
            "AUTH__BROWSER_SESSION__ENABLED": "false",
        }
        for suffix, value in cases.items():
            with self.subTest(suffix=suffix):
                env = with_value(SESSION_ENV, f"DEMO__{suffix}", value)
                errors = self.run_check(manifest(), env)
                self.assertEqual(len(errors), 1)
                self.assertIn(f"testing: API {suffix} is", errors[0])

    def test_browser_sessions_need_redis_and_their_keys_secret(self) -> None:
        no_redis = {**VALUES, "backing": {"redis": {"mode": ""}}}
        self.assertEqual(
            self.run_check(manifest(), SESSION_ENV, values=no_redis),
            ["testing: browser sessions need Redis, backing.redis.mode is unset"],
        )
        errors = self.run_check(manifest(), SESSION_ENV, documents=[])
        self.assertEqual(len(errors), 1)
        self.assertIn("browser session keys come from", errors[0])
        errors = self.run_check(manifest(), SESSION_ENV[:-1])
        self.assertEqual(len(errors), 1)
        self.assertIn("browser session keys come from None", errors[0])

    def test_vendor_and_no_auth_products_set_only_the_cors_origin(self) -> None:
        for auth in ["clerk", "workos", None]:
            with self.subTest(auth=auth):
                product = manifest(auth=auth)
                self.assertEqual(self.run_check(product, CORS_ENV, documents=[]), [])
                errors = self.run_check(product, [], documents=[])
                want = f"testing: API HTTP__CORS_ALLOWED_ORIGINS is None, want {[WEB_ORIGIN]}"
                self.assertEqual(errors, [want])

    def test_a_product_without_web_is_not_checked(self) -> None:
        self.assertEqual(self.run_check(manifest(web=False), []), [])

    def test_a_missing_api_deployment_fails(self) -> None:
        errors = check.check_api_origins([], VALUES, [], manifest(), "testing")
        self.assertEqual(errors, ["testing: the chart renders no Deployment demo-api"])


class ReplicaTest(unittest.TestCase):
    def test_production_web_runs_two_pods_behind_a_pdb(self) -> None:
        deployment = {
            "kind": "Deployment",
            "metadata": {"name": "demo-web"},
            "spec": {"replicas": 1},
        }
        errors = check.check_replicas("demo", [deployment], "production")
        self.assertEqual(
            errors,
            [
                "production: demo-web runs 1 replicas, expected 2",
                "production: demo-web runs 1 replicas without a PDB",
            ],
        )
        deployment["spec"]["replicas"] = 2
        budget = {"kind": "PodDisruptionBudget", "metadata": {"name": "demo-web"}}
        self.assertEqual(check.check_replicas("demo", [deployment, budget], "production"), [])


if __name__ == "__main__":
    unittest.main()
