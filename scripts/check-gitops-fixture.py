#!/usr/bin/env python3
"""Renders a generated product's deploy/gitops overlays and the chart with their HelmRelease values.

Usage: scripts/check-gitops-fixture.py <product root> [--deployable]
Needs kustomize and helm on PATH. A fresh product keeps REPLACE_ME in the web runtime and API
values it cannot know, such as vendor keys and issuers; the check lists them, and --deployable
fails on them.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import tempfile
import tomllib
from pathlib import Path

import yaml
from process_runner import run_process

CHART = Path(__file__).resolve().parents[1] / "deploy" / "chart" / "baukit-app"
ENVIRONMENTS = ("testing", "production")
# Production runs two API, worker and web pods so a node drain keeps one serving.
# Every other Deployment runs one.
SCALED_PROCESSES = ("api", "worker", "web")
SCALED_REPLICAS = {"testing": 1, "production": 2}
# The Flagger traffic steps of a platform product's API canary.
CANARY_STEPS = {"testing": [25, 50], "production": [1, 5, 10, 25, 50]}
PLACEHOLDER = "REPLACE_ME"
# The vendor keys the web image accepts; the template ships PLACEHOLDER in their place.
VENDOR_KEYS = {
    "clerk": ("CLERK_PUBLISHABLE_KEY", re.compile(r"pk_(live|test)_[A-Za-z0-9+/=_-]+")),
    "workos": ("WORKOS_CLIENT_ID", re.compile(r"client_[A-Za-z0-9]+")),
}


def output_of(command: list[str]) -> str:
    return run_process(command, check=True, capture_output=True, text=True).stdout


def kustomize(directory: Path) -> list[dict]:
    output = output_of(["kustomize", "build", str(directory)])
    return [document for document in yaml.safe_load_all(output) if document]


def helm_template(app: str, values: dict) -> list[dict]:
    with tempfile.NamedTemporaryFile("w", suffix=".yaml") as handle:
        yaml.safe_dump(values, handle)
        handle.flush()
        output_of(["helm", "lint", "--strict", str(CHART), "-f", handle.name])
        output = output_of(["helm", "template", app, str(CHART), "-f", handle.name])
    return [document for document in yaml.safe_load_all(output) if document]


def host(app: str, environment: str, domain: str) -> str:
    return f"{app}-testing.{domain}" if environment == "testing" else f"{app}.{domain}"


def web_host(app: str, environment: str, domain: str) -> str:
    return f"{app}-web-testing.{domain}" if environment == "testing" else f"{app}-web.{domain}"


def product_listener(app: str, environment: str, section: str) -> dict:
    """The listener of the product Gateway, named after the environment's namespace."""
    return {"name": f"{app}-{environment}", "namespace": "traefik", "sectionName": section}


def check_route(route: dict, environment: str, expected_host: str, listener: dict) -> list[str]:
    name = route["metadata"]["name"]
    spec = route["spec"]
    errors = []
    if spec.get("hostnames") != [expected_host]:
        errors.append(
            f"{environment}: {name} route serves {spec.get('hostnames')}, want {expected_host}"
        )
    if spec.get("parentRefs") != [listener]:
        errors.append(
            f"{environment}: {name} route attaches to {spec.get('parentRefs')}, want {listener}"
        )
    return errors


def check_backends(routes: list[dict], services: set[str], environment: str) -> list[str]:
    targets = {
        backend["name"]
        for route in routes
        for rule in route["spec"]["rules"]
        for backend in rule["backendRefs"]
    }
    return [
        f"{environment}: route targets Service {name}, chart renders {sorted(services)}"
        for name in sorted(targets - services)
    ]


def api_setting(values: dict, suffix: str) -> str | None:
    env = values.get("api", {}).get("env", [])
    own = next((item["value"] for item in env if item["name"].endswith(f"__{suffix}")), None)
    return overrides(values).get(suffix) if own is None else own


def overrides(values: dict) -> dict[str, str]:
    """The settings that every process of the release gets."""
    return values.get("config", {}).get("overrides", {})


ExpectedValue = str | re.Pattern[str] | None


def signs_in_locally(values: dict, manifest: dict, environment: str) -> bool:
    """A Clerk or WorkOS product may use the lab realm in testing, and nowhere else."""
    vendor = manifest["capabilities"].get("auth") in VENDOR_KEYS
    runtime = values.get("web", {}).get("runtime", {})
    return vendor and environment == "testing" and "LOCAL_OIDC_ISSUER" in runtime


def expected_web_env(manifest: dict, values: dict, environment: str) -> dict[str, ExpectedValue]:
    """The web app calls its environment's API host and signs in the way the API expects."""
    api_host = host(manifest["app"]["name"], environment, manifest["gitops"]["domain"])
    env: dict[str, ExpectedValue] = {
        "BAUKIT_WEB_ENVIRONMENT": environment,
        "BAUKIT_WEB_API_URL": f"https://{api_host}",
    }
    auth = manifest["capabilities"].get("auth")
    if auth == "oidc":
        env["BAUKIT_WEB_OIDC_ISSUER"] = api_setting(values, "AUTH__ISSUER")
        env["BAUKIT_WEB_OIDC_CLIENT_ID"] = api_setting(values, "AUTH__BROWSER_SESSION__CLIENT_ID")
        env["BAUKIT_WEB_OIDC_AUDIENCE"] = api_setting(values, "AUTH__AUDIENCE")
    elif signs_in_locally(values, manifest, environment):
        env["BAUKIT_WEB_LOCAL_OIDC_ISSUER"] = api_setting(values, "AUTH__ISSUER")
    elif auth in VENDOR_KEYS:
        name, shape = VENDOR_KEYS[auth]
        env[f"BAUKIT_WEB_{name}"] = shape
    return env


def value_matches(actual: str, want: ExpectedValue) -> bool:
    if isinstance(want, re.Pattern):
        return actual == PLACEHOLDER or want.fullmatch(actual) is not None
    return actual == want


def env_matches(actual: dict[str, str], expected: dict[str, ExpectedValue]) -> bool:
    if actual.keys() != expected.keys():
        return False
    return all(value_matches(actual[name], want) for name, want in expected.items())


def placeholders(values: dict, environment: str) -> list[str]:
    """The web runtime values and settings the product has not filled in yet."""
    runtime = values.get("web", {}).get("runtime", {})
    env = values.get("api", {}).get("env", [])
    left = [f"web.runtime.{name}" for name, value in runtime.items() if value == PLACEHOLDER]
    left += [f"api env {item['name']}" for item in env if item.get("value") == PLACEHOLDER]
    left += [
        f"config.overrides.{name}"
        for name, value in overrides(values).items()
        if value == PLACEHOLDER
    ]
    if values.get("mcp", {}).get("issuer") == PLACEHOLDER:
        left.append("mcp.issuer")
    return [f"{environment}: {name} is still {PLACEHOLDER}" for name in sorted(left)]


def lab_identity_url(manifest: dict) -> str:
    gitops = manifest["gitops"]
    return gitops.get("identity_url", f"https://id.{gitops['domain']}").rstrip("/")


def check_local_auth(values: dict, manifest: dict, environment: str) -> list[str]:
    """With local sign-in the API verifies the lab realm's vendor-shaped tokens."""
    realms = f"{lab_identity_url(manifest)}/realms/"
    issuer = api_setting(values, "AUTH__ISSUER")
    if issuer is None or not issuer.startswith(realms):
        return [f"{environment}: API issuer is {issuer}, want a realm under {realms}"]
    errors = []
    jwks = api_setting(values, "AUTH__JWKS_URI")
    if jwks != f"{issuer}/protocol/openid-connect/certs":
        errors.append(f"{environment}: API JWKS URI is {jwks}, want the keys of {issuer}")
    if manifest["capabilities"]["auth"] == "workos" and not api_setting(values, "AUTH__CLIENT_ID"):
        errors.append(f"{environment}: API client ID is unset")
    return errors


def check_vendor_mcp(values: dict, manifest: dict, environment: str) -> list[str]:
    """MCP takes its tokens from the identity provider that the API trusts."""
    auth = manifest["capabilities"].get("auth")
    mcp = values.get("mcp", {})
    if auth not in VENDOR_KEYS or not mcp.get("enabled"):
        return []
    errors = []
    issuer = mcp.get("issuer", "")
    lab = lab_identity_url(manifest)
    realms = f"{lab}/realms/"
    if signs_in_locally(values, manifest, environment):
        if not issuer.startswith(realms):
            errors.append(f"{environment}: MCP issuer is {issuer}, want a realm under {realms}")
        elif mcp.get("jwksUri") != f"{issuer}/protocol/openid-connect/certs":
            errors.append(f"{environment}: MCP JWKS URI is not the keys of {issuer}")
    elif issuer != PLACEHOLDER and (not issuer.startswith("https://") or issuer.startswith(lab)):
        errors.append(f"{environment}: MCP issuer is {issuer}, want the {auth} issuer")
    return errors


def check_vendor_auth(values: dict, manifest: dict, environment: str) -> list[str]:
    """The API trusts the vendor, or the lab realm when the web app signs in there."""
    auth = manifest["capabilities"].get("auth")
    if auth not in VENDOR_KEYS:
        return []
    if signs_in_locally(values, manifest, environment):
        return check_local_auth(values, manifest, environment)
    errors = []
    issuer = api_setting(values, "AUTH__ISSUER")
    lab = lab_identity_url(manifest)
    vendor_issuer = issuer is not None and issuer.startswith("https://")
    if issuer != PLACEHOLDER and (not vendor_issuer or issuer.startswith(lab)):
        errors.append(f"{environment}: API issuer is {issuer}, want the {auth} issuer")
    if auth == "workos":
        client_id = api_setting(values, "AUTH__CLIENT_ID")
        web = values.get("web", {}).get("runtime", {}).get("WORKOS_CLIENT_ID", client_id)
        if not client_id or web != client_id:
            errors.append(f"{environment}: API client ID {client_id} differs from the web's {web}")
    return errors


def find(documents: list[dict], kind: str, name: str) -> dict | None:
    return next(
        (doc for doc in documents if doc["kind"] == kind and doc["metadata"]["name"] == name),
        None,
    )


def container_env(deployment: dict) -> list[dict]:
    return deployment["spec"]["template"]["spec"]["containers"][0].get("env", [])


def check_web(
    routes: dict[str, dict], values: dict, rendered: list[dict], manifest: dict, environment: str
) -> list[str]:
    app = manifest["app"]["name"]
    domain = manifest["gitops"]["domain"]
    web = manifest["capabilities"].get("web", False)
    route = routes.get(f"{app}-web")
    deployment = find(rendered, "Deployment", f"{app}-web")
    if not web:
        if route or deployment:
            return [f"{environment}: deploys a web app without capabilities.web"]
        return []
    if not route or not deployment:
        return [
            f"{environment}: capabilities.web is set but the web route or Deployment is missing"
        ]
    errors = check_route(
        route,
        environment,
        web_host(app, environment, domain),
        product_listener(app, environment, "web"),
    )
    env = {item["name"]: item.get("value", "") for item in container_env(deployment)}
    expected = expected_web_env(manifest, values, environment)
    if not env_matches(env, expected):
        errors.append(f"{environment}: web env is {env}, want {expected}")
    return errors


def uses_browser_sessions(values: dict, manifest: dict, environment: str) -> bool:
    oidc = manifest["capabilities"].get("auth") == "oidc"
    return oidc or signs_in_locally(values, manifest, environment)


def expected_api_settings(manifest: dict, values: dict, environment: str) -> dict[str, object]:
    """The API trusts its environment's web origin for CORS and for any browser sessions."""
    app = manifest["app"]["name"]
    domain = manifest["gitops"]["domain"]
    origin = f"https://{web_host(app, environment, domain)}"
    settings: dict[str, object] = {"HTTP__CORS_ALLOWED_ORIGINS": [origin]}
    if manifest["capabilities"].get("auth") == "clerk":
        local = signs_in_locally(values, manifest, environment)
        settings["AUTH__AUTHORIZED_PARTIES"] = [f"{app}-web" if local else origin]
    if uses_browser_sessions(values, manifest, environment):
        settings |= {
            "AUTH__BROWSER_SESSION__ENABLED": "true",
            "AUTH__BROWSER_SESSION__REDIRECT_URIS": [f"{origin}/"],
            "AUTH__BROWSER_SESSION__POST_LOGOUT_REDIRECT_URI": f"{origin}/",
            "AUTH__BROWSER_SESSION__PUBLIC_API_ORIGIN": f"https://{host(app, environment, domain)}",
        }
    return settings


def rendered_setting(env: list[dict], suffix: str, want: object) -> object:
    value = next((item.get("value") for item in env if item["name"].endswith(f"__{suffix}")), None)
    if isinstance(want, list) and value is not None:
        return json.loads(value)
    return value


def redis_mode(values: dict) -> str | None:
    return values.get("backing", {}).get("redis", {}).get("mode")


def root_key_source(deployment: dict) -> dict | None:
    """The Secret name and key behind the mounted root key of the data keys."""
    for volume in deployment["spec"]["template"]["spec"].get("volumes", []):
        for source in volume.get("projected", {}).get("sources", []):
            secret = source.get("secret", {})
            for item in secret.get("items", []):
                if item["path"].endswith("__DATA_KEYS__ROOT_KEY"):
                    return {"name": secret["name"], "key": item["key"]}
    return None


def check_root_key(
    documents: list[dict], rendered: list[dict], manifest: dict, environment: str
) -> list[str]:
    """The API and the worker of a product with sign-in do not start without the root key."""
    if not manifest["capabilities"].get("auth"):
        return []
    app = manifest["app"]["name"]
    errors = []
    for name in [f"{app}-api", f"{app}-worker"]:
        deployment = find(rendered, "Deployment", name)
        if deployment is None:
            continue
        source = root_key_source(deployment)
        secret = source and find(documents, "Secret", source["name"])
        if not secret or source["key"] not in secret.get("stringData", {}):
            errors.append(f"{environment}: the root key of {name} is {source}, not a Secret here")
    return errors


def check_api_origins(
    values: dict, rendered: list[dict], manifest: dict, environment: str
) -> list[str]:
    if not manifest["capabilities"].get("web", False):
        return []
    app = manifest["app"]["name"]
    api = find(rendered, "Deployment", f"{app}-api")
    if api is None:
        return [f"{environment}: the chart renders no Deployment {app}-api"]
    env = container_env(api)
    errors = [
        f"{environment}: API {suffix} is {actual}, want {want}"
        for suffix, want in expected_api_settings(manifest, values, environment).items()
        if (actual := rendered_setting(env, suffix, want)) != want
    ]
    if uses_browser_sessions(values, manifest, environment) and not redis_mode(values):
        errors.append(f"{environment}: browser sessions need Redis, backing.redis.mode is unset")
    return errors


def check_environment(root: Path, manifest: dict, environment: str) -> tuple[list[str], list[str]]:
    """Returns the errors and the placeholders left in the environment."""
    app = manifest["app"]["name"]
    domain = manifest["gitops"]["domain"]
    expected_host = host(app, environment, domain)
    documents = kustomize(root / "deploy" / "gitops" / environment)
    kinds = {document["kind"] for document in documents}
    errors: list[str] = []
    if "Certificate" in kinds:
        errors.append(f"{environment}: renders a Certificate; the product Gateway holds it")
    for document in documents:
        if document["metadata"].get("namespace") != f"{app}-{environment}":
            errors.append(f"{environment}: {document['kind']} is outside {app}-{environment}")
    routes = {
        document["metadata"]["name"]: document
        for document in documents
        if document["kind"] == "HTTPRoute"
    }
    release = next(document for document in documents if document["kind"] == "HelmRelease")
    values = release["spec"]["values"]
    canary = values.get("canary", {}).get("enabled", False)
    listener = product_listener(app, environment, "api")
    if not canary:
        errors.extend(check_route(routes[app], environment, expected_host, listener))
    if values["deploymentEnvironment"] != environment:
        errors.append(f"{environment}: deploymentEnvironment is {values['deploymentEnvironment']}")
    mcp = manifest["capabilities"].get("mcp", False)
    if values.get("mcp", {}).get("enabled", False) != mcp:
        errors.append(f"{environment}: mcp.enabled differs from capabilities.mcp")
    if mcp and values["mcp"]["resourceUrl"] != f"https://{expected_host}/mcp":
        errors.append(f"{environment}: mcp.resourceUrl is {values['mcp']['resourceUrl']}")
    rendered = helm_template(app, values)
    services = {
        document["metadata"]["name"] for document in rendered if document["kind"] == "Service"
    }
    errors.extend(check_backends(list(routes.values()), services, environment))
    errors.extend(check_web(routes, values, rendered, manifest, environment))
    errors.extend(check_api_origins(values, rendered, manifest, environment))
    errors.extend(check_root_key(documents, rendered, manifest, environment))
    errors.extend(check_vendor_auth(values, manifest, environment))
    errors.extend(check_vendor_mcp(values, manifest, environment))
    if canary:
        errors.extend(check_canary(app, rendered, environment, expected_host, listener))
    errors.extend(check_replicas(app, rendered, environment, canary))
    return errors, placeholders(values, environment)


def expected_replicas(app: str, name: str, environment: str) -> int:
    scaled = {f"{app}-{process}" for process in SCALED_PROCESSES}
    return SCALED_REPLICAS[environment] if name in scaled else 1


def check_canary(
    app: str, rendered: list[dict], environment: str, expected_host: str, listener: dict
) -> list[str]:
    """Flagger writes the API route from the Canary, so its hosts and Gateway must match."""
    canary = find(rendered, "Canary", f"{app}-api")
    if canary is None:
        return [f"{environment}: canary.enabled renders no Canary {app}-api"]
    service = canary["spec"]["service"]
    errors = []
    if service.get("hosts") != [expected_host]:
        errors.append(f"{environment}: Canary serves {service.get('hosts')}, want {expected_host}")
    if service.get("gatewayRefs") != [listener]:
        errors.append(
            f"{environment}: Canary attaches to {service.get('gatewayRefs')}, want {listener}"
        )
    weights = canary["spec"]["analysis"].get("stepWeights")
    if weights != CANARY_STEPS[environment]:
        errors.append(f"{environment}: Canary steps {weights}, want {CANARY_STEPS[environment]}")
    return errors


def autoscaled_replicas(rendered: list[dict]) -> dict[str, int]:
    """minReplicas per Deployment that an HPA scales."""
    return {
        document["spec"]["scaleTargetRef"]["name"]: document["spec"].get("minReplicas", 1)
        for document in rendered
        if document["kind"] == "HorizontalPodAutoscaler"
    }


def check_replicas(app: str, rendered: list[dict], environment: str, canary: bool) -> list[str]:
    errors = []
    budgets = {
        document["metadata"]["name"]
        for document in rendered
        if document["kind"] == "PodDisruptionBudget"
    }
    scaled = autoscaled_replicas(rendered)
    errors.extend(
        f"{environment}: renders an HPA for {name}; only a canaried API has one"
        for name in scaled
        if not (canary and name == f"{app}-api")
    )
    for document in rendered:
        if document["kind"] != "Deployment":
            continue
        name = document["metadata"]["name"]
        replicas = scaled.get(name, document["spec"].get("replicas", 1))
        expected = expected_replicas(app, name, environment)
        if replicas != expected:
            errors.append(f"{environment}: {name} runs {replicas} replicas, expected {expected}")
        if expected > 1 and name not in budgets:
            errors.append(f"{environment}: {name} runs {replicas} replicas without a PDB")
    return errors


def parse_arguments(arguments: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="product root")
    parser.add_argument(
        "--deployable",
        action="store_true",
        help=f"fail when an environment still holds {PLACEHOLDER}",
    )
    return parser.parse_args(arguments)


def main(arguments: list[str]) -> int:
    options = parse_arguments(arguments)
    manifest = tomllib.loads((options.root / "baukit.toml").read_text(encoding="utf-8"))
    errors: list[str] = []
    placeholders: list[str] = []
    for environment in ENVIRONMENTS:
        found, left = check_environment(options.root, manifest, environment)
        errors.extend(found)
        placeholders.extend(left)
    if options.deployable:
        errors.extend(placeholders)
    else:
        for placeholder in placeholders:
            print(f"gitops fixture: placeholder left, {placeholder}")
    for error in errors:
        print(f"gitops fixture: {error}", file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
