from __future__ import annotations

import copy
import importlib.util
import sys
import unittest
from pathlib import Path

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


def web_deployment(env: list[dict]) -> dict:
    return {
        "kind": "Deployment",
        "metadata": {"name": "demo-web"},
        "spec": {"template": {"spec": {"containers": [{"name": "web", "env": env}]}}},
    }


VALUES = {"api": {"env": [{"name": "DEMO__AUTH__ISSUER", "value": ISSUER}]}}
WEB_ENV = [
    {"name": "BAUKIT_WEB_API_URL", "value": "https://demo-testing.lab.example.com"},
    {"name": "BAUKIT_WEB_OIDC_ISSUER", "value": ISSUER},
]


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

    def test_the_runtime_env_must_point_at_the_api_host_and_issuer(self) -> None:
        production_api = [dict(WEB_ENV[0], value="https://demo.lab.example.com"), WEB_ENV[1]]
        other_issuer = [WEB_ENV[0], dict(WEB_ENV[1], value="https://other.example.com/realms/x")]
        for env in [production_api, other_issuer, WEB_ENV[:1], []]:
            with self.subTest(env=env):
                errors = self.run_check(
                    manifest(), {"demo-web": web_route()}, [web_deployment(copy.deepcopy(env))]
                )
                self.assertEqual(len(errors), 1)
                self.assertIn("testing: web env is", errors[0])

    def test_products_without_oidc_pass_only_the_api_url(self) -> None:
        routes = {"demo-web": web_route()}
        for auth in [None, "clerk"]:
            with self.subTest(auth=auth):
                product = manifest(auth=auth)
                self.assertEqual(self.run_check(product, routes, [web_deployment(WEB_ENV[:1])]), [])
                errors = self.run_check(product, routes, [web_deployment(WEB_ENV)])
                self.assertEqual(len(errors), 1)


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
