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


def manifest(web: bool = True, auth: str | None = "oidc") -> dict:
    capabilities: dict = {"web": web}
    if auth:
        capabilities["auth"] = auth
    return {"app": {"name": "demo"}, "gitops": {"domain": DOMAIN}, "capabilities": capabilities}


def web_route(host: str = "demo-web-testing.lab.example.com") -> dict:
    return {
        "metadata": {"name": "demo-web"},
        "spec": {
            "parentRefs": [{"name": "demo-testing", "namespace": "traefik", "sectionName": "web"}],
            "hostnames": [host],
            "rules": [{"backendRefs": [{"name": "demo-web", "port": 80}]}],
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
    {"name": "BAUKIT_WEB_ENVIRONMENT", "value": "testing"},
    {"name": "BAUKIT_WEB_API_URL", "value": "https://demo-testing.lab.example.com"},
    {"name": "BAUKIT_WEB_OIDC_ISSUER", "value": ISSUER},
    {"name": "BAUKIT_WEB_OIDC_CLIENT_ID", "value": "demo-testing"},
    {"name": "BAUKIT_WEB_OIDC_AUDIENCE", "value": "demo-testing"},
]
API_URL_ONLY = WEB_ENV[:2]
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
]
ROOT_KEY_VOLUME = {
    "name": "baukit-secrets",
    "projected": {
        "sources": [
            {"secret": {"name": "demo-runtime"}},
            {
                "secret": {
                    "name": "demo-data-keys",
                    "items": [{"key": "current", "path": "DEMO__DATA_KEYS__ROOT_KEY"}],
                }
            },
        ]
    },
}
ROOT_KEY_SECRET = {
    "kind": "Secret",
    "metadata": {"name": "demo-data-keys"},
    "stringData": {"current": "REPLACE_ME"},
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
            errors,
            [
                "testing: demo-web route serves ['demo-testing.lab.example.com'], "
                "want demo-web-testing.lab.example.com"
            ],
        )

    def test_a_route_must_name_the_web_listener_of_the_product_gateway(self) -> None:
        route = web_route()
        del route["spec"]["parentRefs"][0]["sectionName"]
        errors = self.run_check(manifest(), {"demo-web": route}, [web_deployment(WEB_ENV)])
        self.assertEqual(len(errors), 1)
        self.assertIn("demo-web route attaches to", errors[0])

    def test_a_route_on_the_platform_gateway_is_refused(self) -> None:
        route = web_route()
        route["spec"]["parentRefs"] = [
            {"name": "platform", "namespace": "traefik", "sectionName": "https"}
        ]
        errors = self.run_check(manifest(), {"demo-web": route}, [web_deployment(WEB_ENV)])
        self.assertEqual(len(errors), 1)
        self.assertIn("want {'name': 'demo-testing'", errors[0])

    def test_every_backend_must_be_a_rendered_service(self) -> None:
        route = web_route()
        self.assertEqual(check.check_backends([route], {"demo-web"}, "testing"), [])
        self.assertEqual(
            check.check_backends([route], {"demo"}, "testing"),
            ["testing: route targets Service demo-web, chart renders ['demo']"],
        )

    def test_the_oidc_runtime_env_must_match_the_api(self) -> None:
        cases = [
            with_value(WEB_ENV, "BAUKIT_WEB_API_URL", "https://demo.lab.example.com"),
            with_value(WEB_ENV, "BAUKIT_WEB_OIDC_ISSUER", "https://other.example.com/realms/x"),
            with_value(WEB_ENV, "BAUKIT_WEB_OIDC_CLIENT_ID", "demo-web"),
            with_value(WEB_ENV, "BAUKIT_WEB_OIDC_AUDIENCE", "demo-production"),
            WEB_ENV[:3],
            WEB_ENV[1:],
            with_value(WEB_ENV, "BAUKIT_WEB_ENVIRONMENT", "production"),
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
            ("clerk", "CLERK_PUBLISHABLE_KEY", "pk_test_example", "sk_test_abc"),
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


class PlaceholderTest(unittest.TestCase):
    def test_each_environment_lists_runtime_and_api_values_left_as_the_placeholder(self) -> None:
        values = {
            "api": {
                "env": [
                    {"name": "DEMO__AUTH__ISSUER", "value": "REPLACE_ME"},
                    {"name": "DEMO__AUTH__CLIENT_ID", "value": "client_01HXYZ"},
                ]
            },
            "config": {"overrides": {"AUTH__JWKS_URI": "REPLACE_ME", "HTTP__PORT": "8080"}},
            "mcp": {"issuer": "REPLACE_ME"},
            "web": {
                "runtime": {
                    "API_URL": "https://demo.lab.example.com",
                    "WORKOS_CLIENT_ID": "REPLACE_ME",
                    "CLERK_PUBLISHABLE_KEY": "REPLACE_ME",
                }
            },
        }
        for environment in ["testing", "production"]:
            with self.subTest(environment=environment):
                self.assertEqual(
                    check.placeholders(values, environment),
                    [
                        f"{environment}: api env DEMO__AUTH__ISSUER is still REPLACE_ME",
                        f"{environment}: config.overrides.AUTH__JWKS_URI is still REPLACE_ME",
                        f"{environment}: mcp.issuer is still REPLACE_ME",
                        f"{environment}: web.runtime.CLERK_PUBLISHABLE_KEY is still REPLACE_ME",
                        f"{environment}: web.runtime.WORKOS_CLIENT_ID is still REPLACE_ME",
                    ],
                )

    def test_filled_values_and_products_without_web_or_auth_list_none(self) -> None:
        filled = {
            "api": {"env": [{"name": "DEMO__AUTH__ISSUER", "value": "https://clerk.example.com"}]},
            "web": {"runtime": {"CLERK_PUBLISHABLE_KEY": "pk_live_example"}},
        }
        secret_ref = {"name": "DEMO__KEYS", "valueFrom": {"secretKeyRef": {"name": "s"}}}
        self.assertEqual(check.placeholders(filled, "production"), [])
        self.assertEqual(check.placeholders({}, "production"), [])
        self.assertEqual(check.placeholders({"api": {"env": [secret_ref]}}, "testing"), [])


def vendor_values(issuer: str, client_id: str | None = None, web_client: str | None = None) -> dict:
    overrides = {"AUTH__ISSUER": issuer}
    if client_id is not None:
        overrides["AUTH__CLIENT_ID"] = client_id
    values: dict = {"config": {"overrides": overrides}}
    if web_client is not None:
        values["web"] = {"runtime": {"WORKOS_CLIENT_ID": web_client}}
    return values


class VendorAuthTest(unittest.TestCase):
    LAB = "https://id.lab.example.com/realms/demo"

    def run_check(self, auth: str | None, values: dict) -> list[str]:
        return check.check_vendor_auth(values, manifest(auth=auth), "production")

    def test_a_vendor_issuer_is_the_placeholder_or_a_vendor_url(self) -> None:
        for issuer in ["REPLACE_ME", "https://clerk.demo.example.com"]:
            with self.subTest(issuer=issuer):
                self.assertEqual(self.run_check("clerk", vendor_values(issuer)), [])
        for issuer in [self.LAB, "http://clerk.demo.example.com", ""]:
            with self.subTest(issuer=issuer):
                self.assertEqual(
                    self.run_check("clerk", vendor_values(issuer)),
                    [f"production: API issuer is {issuer}, want the clerk issuer"],
                )
        self.assertEqual(
            self.run_check("clerk", {}),
            ["production: API issuer is None, want the clerk issuer"],
        )

    def test_the_lab_realm_counts_when_the_manifest_names_its_own_identity_url(self) -> None:
        product = manifest(auth="clerk")
        product["gitops"]["identity_url"] = "https://login.example.org/"
        lab = vendor_values("https://login.example.org/realms/demo")
        errors = check.check_vendor_auth(lab, product, "testing")
        self.assertEqual(len(errors), 1)
        self.assertEqual(check.check_vendor_auth(vendor_values(self.LAB), product, "testing"), [])

    def test_workos_needs_one_client_id_for_the_api_and_the_web(self) -> None:
        for client_id, web_client in [
            ("REPLACE_ME", "REPLACE_ME"),
            ("client_01HXYZ", "client_01HXYZ"),
            ("client_01HXYZ", None),
        ]:
            with self.subTest(client_id=client_id, web_client=web_client):
                values = vendor_values("https://api.workos.com/", client_id, web_client)
                self.assertEqual(self.run_check("workos", values), [])
        for client_id, web_client in [
            (None, None),
            ("", None),
            ("client_01HXYZ", "client_other"),
            ("REPLACE_ME", "client_01HXYZ"),
        ]:
            with self.subTest(client_id=client_id, web_client=web_client):
                values = vendor_values("https://api.workos.com/", client_id, web_client)
                errors = self.run_check("workos", values)
                self.assertEqual(len(errors), 1)
                self.assertIn("API client ID", errors[0])

    def test_oidc_and_no_auth_products_are_not_checked(self) -> None:
        self.assertEqual(self.run_check("oidc", vendor_values(self.LAB)), [])
        self.assertEqual(self.run_check(None, {}), [])


def local_values(auth: str) -> dict:
    issuer = VendorAuthTest.LAB
    env = [
        {"name": "DEMO__AUTH__ISSUER", "value": issuer},
        {"name": "DEMO__AUTH__JWKS_URI", "value": f"{issuer}/protocol/openid-connect/certs"},
    ]
    if auth == "workos":
        env.append({"name": "DEMO__AUTH__CLIENT_ID", "value": "client_demo_local"})
    return {
        "api": {"env": env},
        "web": {"runtime": {"LOCAL_OIDC_ISSUER": issuer}},
        "backing": {"redis": {"mode": "dedicated"}},
    }


class LocalSignInTest(unittest.TestCase):
    LOCAL_ENV = [
        *API_URL_ONLY,
        {"name": "BAUKIT_WEB_LOCAL_OIDC_ISSUER", "value": VendorAuthTest.LAB},
    ]

    def test_testing_may_sign_in_on_the_lab_realm_and_production_may_not(self) -> None:
        for auth in ["clerk", "workos"]:
            with self.subTest(auth=auth):
                values = local_values(auth)
                product = manifest(auth=auth)
                self.assertEqual(check.check_vendor_auth(values, product, "testing"), [])
                errors = check.check_vendor_auth(values, product, "production")
                self.assertIn(
                    f"production: API issuer is {VendorAuthTest.LAB}, want the {auth} issuer",
                    errors,
                )

    def test_the_api_must_trust_the_realm_and_its_keys(self) -> None:
        product = manifest(auth="workos")
        cases = {
            "ISSUER": ("https://api.workos.com/", "want a realm under"),
            "JWKS_URI": ("https://api.workos.com/jwks", "want the keys of"),
            "CLIENT_ID": ("", "API client ID is unset"),
        }
        for suffix, (value, message) in cases.items():
            with self.subTest(suffix=suffix):
                values = local_values("workos")
                env = with_value(values["api"]["env"], f"DEMO__AUTH__{suffix}", value)
                values["api"]["env"] = env
                errors = check.check_vendor_auth(values, product, "testing")
                self.assertEqual(len(errors), 1)
                self.assertIn(message, errors[0])

    def test_mcp_takes_tokens_of_the_provider_the_api_trusts(self) -> None:
        lab = {
            "issuer": VendorAuthTest.LAB,
            "jwksUri": f"{VendorAuthTest.LAB}/protocol/openid-connect/certs",
        }
        vendor = {"issuer": "https://clerk.demo.example.com"}
        for environment, mcp, error in [
            ("testing", lab, None),
            ("testing", {"issuer": VendorAuthTest.LAB}, "MCP JWKS URI"),
            ("testing", vendor, "want a realm under"),
            ("production", vendor, None),
            ("production", {"issuer": "REPLACE_ME"}, None),
            ("production", lab, "want the clerk issuer"),
        ]:
            with self.subTest(environment=environment, mcp=mcp):
                values = {**local_values("clerk"), "mcp": {"enabled": True, **mcp}}
                errors = check.check_vendor_mcp(values, manifest(auth="clerk"), environment)
                self.assertEqual(len(errors), 0 if error is None else 1, errors)
                self.assertIn(error or "", "".join(errors))

    def test_the_web_env_names_the_issuer_the_api_trusts_and_no_vendor_key(self) -> None:
        routes = {"demo-web": web_route()}
        product = manifest(auth="clerk")
        values = local_values("clerk")
        key = {"name": "BAUKIT_WEB_CLERK_PUBLISHABLE_KEY", "value": "pk_test_example"}
        other = "https://id.lab.example.com/realms/other"
        cases = [
            (self.LOCAL_ENV, 0),
            ([*self.LOCAL_ENV, key], 1),
            (with_value(self.LOCAL_ENV, "BAUKIT_WEB_LOCAL_OIDC_ISSUER", other), 1),
        ]
        for env, count in cases:
            with self.subTest(env=env):
                rendered = [web_deployment(env)]
                errors = check.check_web(routes, values, rendered, product, "testing")
                self.assertEqual(len(errors), count)

    def test_the_api_needs_browser_sessions_for_the_web_client(self) -> None:
        product = manifest(auth="clerk")
        values = local_values("clerk")
        parties = {"name": "DEMO__AUTH__AUTHORIZED_PARTIES", "value": '["demo-web"]'}
        origin = dict(parties, value=f'["{WEB_ORIGIN}"]')
        for env, passes in [
            ([*SESSION_ENV, parties], True),
            ([*SESSION_ENV, origin], False),
            ([*CORS_ENV, parties], False),
        ]:
            with self.subTest(env=env):
                api = deployment("demo-api", env)
                errors = check.check_api_origins(values, [api], product, "testing")
                self.assertEqual(errors == [], passes, errors)


class MainTest(unittest.TestCase):
    PLACEHOLDER = "production: api env DEMO__AUTH__ISSUER is still REPLACE_ME"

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

    def test_a_fresh_fixture_lists_its_placeholders_and_passes(self) -> None:
        code, stdout, stderr = self.run_main()
        self.assertEqual(code, 0)
        self.assertEqual(stdout, f"gitops fixture: placeholder left, {self.PLACEHOLDER}\n")
        self.assertEqual(stderr, "")

    def test_deployable_fails_on_a_placeholder(self) -> None:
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
    ) -> list[str]:
        api = deployment("demo-api", api_env)
        return check.check_api_origins(values, [api], product, "testing")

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

    def test_browser_sessions_need_redis(self) -> None:
        no_redis = {**VALUES, "backing": {"redis": {"mode": ""}}}
        self.assertEqual(
            self.run_check(manifest(), SESSION_ENV, values=no_redis),
            ["testing: browser sessions need Redis, backing.redis.mode is unset"],
        )

    def test_vendor_and_no_auth_products_set_only_the_cors_origin(self) -> None:
        for auth in ["workos", None]:
            with self.subTest(auth=auth):
                product = manifest(auth=auth)
                self.assertEqual(self.run_check(product, CORS_ENV), [])
                errors = self.run_check(product, [])
                want = f"testing: API HTTP__CORS_ALLOWED_ORIGINS is None, want {[WEB_ORIGIN]}"
                self.assertEqual(errors, [want])

    def test_clerk_also_trusts_the_web_origin_as_authorized_party(self) -> None:
        product = manifest(auth="clerk")
        parties = {"name": "DEMO__AUTH__AUTHORIZED_PARTIES", "value": f'["{WEB_ORIGIN}"]'}
        self.assertEqual(self.run_check(product, [*CORS_ENV, parties]), [])
        localhost = dict(parties, value='["http://localhost:5173"]')
        for env, actual in [(CORS_ENV, None), ([*CORS_ENV, localhost], ["http://localhost:5173"])]:
            with self.subTest(actual=actual):
                errors = self.run_check(product, env)
                want = f"testing: API AUTH__AUTHORIZED_PARTIES is {actual}, want {[WEB_ORIGIN]}"
                self.assertEqual(errors, [want])

    def test_a_product_without_web_is_not_checked(self) -> None:
        self.assertEqual(self.run_check(manifest(web=False), []), [])

    def test_a_missing_api_deployment_fails(self) -> None:
        errors = check.check_api_origins(VALUES, [], manifest(), "testing")
        self.assertEqual(errors, ["testing: the chart renders no Deployment demo-api"])


class CheckRootKeyTest(unittest.TestCase):
    def run_check(
        self,
        auth: str | None = "oidc",
        unmounted: str | None = None,
        documents: tuple[dict, ...] = (ROOT_KEY_SECRET,),
    ) -> list[str]:
        rendered = [deployment(name, []) for name in ["demo-api", "demo-worker"]]
        for process in rendered:
            if process["metadata"]["name"] != unmounted:
                process["spec"]["template"]["spec"]["volumes"] = [ROOT_KEY_VOLUME]
        return check.check_root_key(list(documents), rendered, manifest(auth=auth), "testing")

    def test_each_process_with_the_root_key_of_a_secret_here_passes(self) -> None:
        for auth in ["oidc", "clerk", "workos"]:
            with self.subTest(auth=auth):
                self.assertEqual(self.run_check(auth), [])

    def test_a_process_without_the_root_key_fails(self) -> None:
        for name in ["demo-api", "demo-worker"]:
            with self.subTest(name=name):
                self.assertEqual(
                    self.run_check(unmounted=name),
                    [f"testing: the root key of {name} is None, not a Secret here"],
                )

    def test_a_root_key_from_a_missing_secret_fails(self) -> None:
        self.assertEqual(len(self.run_check(documents=())), 2)

    def test_a_product_without_auth_needs_no_root_key(self) -> None:
        self.assertEqual(self.run_check(auth=None, documents=()), [])


class ReplicaTest(unittest.TestCase):
    def test_production_web_runs_two_pods_behind_a_pdb(self) -> None:
        deployment = {
            "kind": "Deployment",
            "metadata": {"name": "demo-web"},
            "spec": {"replicas": 1},
        }
        errors = check.check_replicas("demo", [deployment], "production", canary=False)
        self.assertEqual(
            errors,
            [
                "production: demo-web runs 1 replicas, expected 2",
                "production: demo-web runs 1 replicas without a PDB",
            ],
        )
        deployment["spec"]["replicas"] = 2
        budget = {"kind": "PodDisruptionBudget", "metadata": {"name": "demo-web"}}
        self.assertEqual(
            check.check_replicas("demo", [deployment, budget], "production", canary=False), []
        )

    def test_only_a_canaried_api_may_scale_through_an_hpa(self) -> None:
        api = {"kind": "Deployment", "metadata": {"name": "demo-api"}, "spec": {"replicas": 1}}
        budget = {"kind": "PodDisruptionBudget", "metadata": {"name": "demo-api"}}
        hpa = {
            "kind": "HorizontalPodAutoscaler",
            "metadata": {"name": "demo-api"},
            "spec": {"scaleTargetRef": {"name": "demo-api"}, "minReplicas": 2},
        }
        rendered = [api, budget, hpa]
        self.assertEqual(check.check_replicas("demo", rendered, "production", canary=True), [])
        self.assertEqual(
            check.check_replicas("demo", rendered, "production", canary=False),
            ["production: renders an HPA for demo-api; only a canaried API has one"],
        )


def canary(hosts: list[str], weights: list[int]) -> dict:
    return {
        "kind": "Canary",
        "metadata": {"name": "demo-api"},
        "spec": {
            "service": {"hosts": hosts, "gatewayRefs": [LISTENER]},
            "analysis": {"stepWeights": weights},
        },
    }


LISTENER = {"name": "demo-production", "namespace": "traefik", "sectionName": "api"}
HOST = "demo.lab.example.com"


class CanaryTest(unittest.TestCase):
    def run_check(self, rendered: list[dict]) -> list[str]:
        return check.check_canary("demo", rendered, "production", HOST, LISTENER)

    def test_the_canary_serves_the_api_host_on_the_product_gateway_in_steps(self) -> None:
        self.assertEqual(self.run_check([canary([HOST], [1, 5, 10, 25, 50])]), [])

    def test_a_missing_canary_wrong_host_or_steps_fail(self) -> None:
        self.assertEqual(
            self.run_check([]), ["production: canary.enabled renders no Canary demo-api"]
        )
        self.assertEqual(
            self.run_check([canary(["demo-testing.lab.example.com"], [25, 50])]),
            [
                "production: Canary serves ['demo-testing.lab.example.com'], want " + HOST,
                "production: Canary steps [25, 50], want [1, 5, 10, 25, 50]",
            ],
        )


if __name__ == "__main__":
    unittest.main()
