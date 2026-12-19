#!/usr/bin/env python3
"""Checks Keycloak against a client that authenticates with a ServiceAccount token.

tests/keycloak-client-assertion runs each check against a port-forward to Keycloak. The requests
carry the form fields baukit-auth's OAuthClient sends for `client_assertion_file`.

  grants       client credentials, code exchange with PKCE, and introspection of both access tokens
  denied       a token that differs from the accepted one in one claim gets `invalid_client`
  expired      the accepted token itself gets `invalid_client` after its `exp`
  no-secret    no Secret, ConfigMap or realm file in a kubectl list holds a client secret
"""

from __future__ import annotations

import argparse
import base64
import binascii
import hashlib
import html.parser
import http.client
import json
import re
import secrets
import sys
import time
import urllib.parse
from collections.abc import Iterator
from dataclasses import dataclass, field
from http import HTTPStatus
from http.cookies import SimpleCookie
from pathlib import Path

JWT_BEARER_ASSERTION = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"
FEDERATED_JWT = "federated-jwt"
LOGIN_FORM = "kc-form-login"
REFUSED = (HTTPStatus.BAD_REQUEST, HTTPStatus.UNAUTHORIZED)
REQUEST_TIMEOUT_SECONDS = 30
EXPIRY_MARGIN_SECONDS = 60
EXPIRY_POLL_SECONDS = 2
JWT_PARTS = 3
COMPARED_CLAIMS = ("iss", "sub", "aud")
SECRET_NAME = re.compile(r"client[-_.]?secret", re.IGNORECASE)


class CheckFailed(Exception):
    """Keycloak or the cluster did not behave as the check requires."""


@dataclass
class Response:
    status: int
    location: str
    body: bytes

    def json(self) -> dict:
        try:
            document = json.loads(self.body)
        except ValueError as error:
            raise CheckFailed(f"status {self.status} without a JSON body") from error
        if not isinstance(document, dict):
            raise CheckFailed(f"status {self.status} with a JSON body that is no object")
        return document


@dataclass
class Session:
    """One HTTP client with a cookie jar. Keycloak marks its login cookies Secure, so the jar keeps
    them although the port-forward is plain HTTP on loopback."""

    origin: str
    cookies: dict[str, str] = field(default_factory=dict)

    def request(self, path: str, form: dict[str, str] | None = None) -> Response:
        headers = {}
        if self.cookies:
            headers["cookie"] = "; ".join(f"{key}={value}" for key, value in self.cookies.items())
        body = None
        if form is not None:
            headers["content-type"] = "application/x-www-form-urlencoded"
            body = urllib.parse.urlencode(form)
        connection = http.client.HTTPConnection(
            urllib.parse.urlsplit(self.origin).netloc, timeout=REQUEST_TIMEOUT_SECONDS
        )
        try:
            connection.request("GET" if form is None else "POST", path, body, headers)
            answer = connection.getresponse()
            for value in answer.headers.get_all("set-cookie") or []:
                self.cookies.update({key: item.value for key, item in SimpleCookie(value).items()})
            return Response(answer.status, answer.headers.get("location", ""), answer.read())
        finally:
            connection.close()


@dataclass(frozen=True)
class Client:
    keycloak_url: str
    issuer: str
    client_id: str

    def path(self, endpoint: str) -> str:
        realm = urllib.parse.urlsplit(self.issuer).path
        return f"{realm}/protocol/openid-connect/{endpoint}"

    def post(self, endpoint: str, assertion: str, form: dict[str, str]) -> Response:
        authenticated = form | {
            "client_id": self.client_id,
            "client_assertion_type": JWT_BEARER_ASSERTION,
            "client_assertion": assertion,
        }
        return Session(self.keycloak_url).request(self.path(endpoint), authenticated)

    def client_credentials(self, assertion: str) -> Response:
        return self.post("token", assertion, {"grant_type": "client_credentials"})


def access_token(response: Response, grant: str) -> str:
    document = response.json()
    token = document.get("access_token")
    if response.status != HTTPStatus.OK or not isinstance(token, str):
        raise CheckFailed(f"{grant}: status {response.status}, error {document.get('error')!r}")
    return token


def require_active(client: Client, assertion: str, token: str, grant: str) -> None:
    response = client.post("token/introspect", assertion, {"token": token})
    document = response.json()
    if response.status != HTTPStatus.OK or document.get("active") is not True:
        raise CheckFailed(f"introspection after {grant}: status {response.status}, {document}")
    if document.get("client_id") != client.client_id:
        raise CheckFailed(f"introspection after {grant} names {document.get('client_id')!r}")


class LoginForm(html.parser.HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.action = ""

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attributes = dict(attrs)
        if tag == "form" and attributes.get("id") == LOGIN_FORM:
            self.action = attributes.get("action") or ""


def login_action(page: Response) -> str:
    form = LoginForm()
    form.feed(page.body.decode("utf-8", "replace"))
    if page.status != HTTPStatus.OK or not form.action:
        raise CheckFailed(f"the authorization endpoint showed no login form, status {page.status}")
    action = urllib.parse.urlsplit(form.action)
    return urllib.parse.urlunsplit(("", "", action.path, action.query, ""))


def base64url(value: bytes) -> str:
    return base64.urlsafe_b64encode(value).rstrip(b"=").decode()


@dataclass(frozen=True)
class User:
    name: str
    password: str
    redirect_uri: str


def authorization_code(client: Client, user: User, verifier: str) -> str:
    state = secrets.token_urlsafe(16)
    query = urllib.parse.urlencode(
        {
            "response_type": "code",
            "client_id": client.client_id,
            "redirect_uri": user.redirect_uri,
            "scope": "openid",
            "state": state,
            "code_challenge": base64url(hashlib.sha256(verifier.encode()).digest()),
            "code_challenge_method": "S256",
        }
    )
    browser = Session(client.keycloak_url)
    page = browser.request(f"{client.path('auth')}?{query}")
    answer = browser.request(login_action(page), {"username": user.name, "password": user.password})
    if answer.status != HTTPStatus.FOUND or not answer.location.startswith(user.redirect_uri):
        raise CheckFailed(f"the login did not redirect to the client, status {answer.status}")
    callback = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(answer.location).query))
    if callback.get("state") != state or callback.get("iss") != client.issuer:
        raise CheckFailed("the callback carries another state or issuer")
    if "code" not in callback:
        raise CheckFailed(f"the callback carries no code, error {callback.get('error')!r}")
    return callback["code"]


def check_grants(client: Client, assertion: str, user: User) -> None:
    token = access_token(client.client_credentials(assertion), "client credentials")
    require_active(client, assertion, token, "client credentials")
    print("PASS: client credentials and introspection")
    verifier = secrets.token_urlsafe(48)
    exchange = {
        "grant_type": "authorization_code",
        "code": authorization_code(client, user, verifier),
        "redirect_uri": user.redirect_uri,
        "code_verifier": verifier,
    }
    token = access_token(client.post("token", assertion, exchange), "code exchange")
    require_active(client, assertion, token, "code exchange")
    print("PASS: code exchange and introspection")


def claims(token: str) -> dict:
    parts = token.split(".")
    if len(parts) != JWT_PARTS:
        raise CheckFailed("the ServiceAccount token is no JWT")
    try:
        return json.loads(base64.urlsafe_b64decode(parts[1] + "=" * (-len(parts[1]) % 4)))
    except ValueError as error:
        raise CheckFailed("the ServiceAccount token has no JSON payload") from error


def require_refused(response: Response, what: str) -> None:
    document = response.json()
    if response.status not in REFUSED or document.get("error") != "invalid_client":
        raise CheckFailed(f"{what}: status {response.status}, error {document.get('error')!r}")
    print(f"PASS: Keycloak refuses {what} with {response.status} invalid_client")


def check_denied(client: Client, accepted: str, denied: str, claim: str) -> None:
    """The accepted token goes first, so a refusal of everything does not pass as a denial."""
    good, bad = claims(accepted), claims(denied)
    different = [name for name in COMPARED_CLAIMS if good.get(name) != bad.get(name)]
    if different != [claim]:
        raise CheckFailed(f"the denied token differs in {different}, want only {claim!r}")
    access_token(client.client_credentials(accepted), "the accepted token")
    if bad["exp"] <= time.time():
        raise CheckFailed("the denied token has expired, so its refusal proves nothing")
    require_refused(client.client_credentials(denied), f"a token with another {claim!r}")


def check_expired(client: Client, token: str) -> None:
    access_token(client.client_credentials(token), "the token before its expiry")
    exp = claims(token)["exp"]
    first_check = exp + (1 if EXPIRY_MARGIN_SECONDS > 0 else 0)
    wait = first_check - time.time()
    print(f"waiting {max(wait, 0):.0f}s for the token to expire", flush=True)
    if wait > 0:
        time.sleep(wait)
    deadline = exp + EXPIRY_MARGIN_SECONDS
    response = client.client_credentials(token)
    while response.status not in REFUSED and time.time() < deadline:
        remaining = deadline - time.time()
        time.sleep(min(EXPIRY_POLL_SECONDS, max(remaining, 0)))
        response = client.client_credentials(token)
    require_refused(response, "the token after its expiry")


def texts(item: dict) -> Iterator[tuple[str, str]]:
    for key, value in (item.get("data") or {}).items():
        if item.get("kind") != "Secret":
            yield key, value
            continue
        try:
            yield key, base64.b64decode(value, validate=True).decode("utf-8", "replace")
        except binascii.Error as error:
            raise CheckFailed(f"{item['metadata']['name']}/{key} is not base64") from error


def realm_clients(text: str) -> list[dict]:
    try:
        document = json.loads(text)
    except ValueError:
        return []
    if not isinstance(document, dict) or "realm" not in document:
        return []
    return [client for client in document.get("clients") or [] if isinstance(client, dict)]


def client_secret_findings(where: str, key: str, text: str, client_id: str) -> list[str]:
    findings = []
    if SECRET_NAME.search(key):
        findings.append(f"{where} has the key {key}")
    clients = realm_clients(text)
    findings += [
        f"{where} key {key}: realm client {client.get('clientId')} has a secret"
        for client in clients
        if client.get("secret")
    ]
    if not clients and client_id in text and SECRET_NAME.search(text):
        findings.append(f"{where} key {key} names {client_id} and a client secret")
    return findings


def check_no_secret(items: list[dict], client_id: str) -> None:
    findings: list[str] = []
    authenticators = []
    kinds = {item.get("kind") for item in items}
    if not {"Secret", "ConfigMap"} <= kinds:
        raise CheckFailed(f"the list holds {sorted(map(str, kinds))}, want Secrets and ConfigMaps")
    for item in items:
        metadata = item["metadata"]
        where = f"{item['kind']} {metadata['namespace']}/{metadata['name']}"
        for key, text in texts(item):
            findings += client_secret_findings(where, key, text, client_id)
            authenticators += [
                client.get("clientAuthenticatorType")
                for client in realm_clients(text)
                if client.get("clientId") == client_id
            ]
    if findings:
        raise CheckFailed("; ".join(findings))
    if not authenticators or set(authenticators) != {FEDERATED_JWT}:
        raise CheckFailed(f"the realm files authenticate {client_id} with {authenticators}")
    print(f"PASS: {len(items)} Secrets and ConfigMaps hold no client secret")


def parser() -> argparse.ArgumentParser:
    result = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    result.add_argument("--client-id", required=True)
    checks = result.add_subparsers(dest="check", required=True)
    keycloak = argparse.ArgumentParser(add_help=False)
    keycloak.add_argument("--keycloak-url", required=True)
    keycloak.add_argument("--issuer", required=True)
    keycloak.add_argument("--token-file", type=Path, required=True)
    grants = checks.add_parser("grants", parents=[keycloak])
    grants.add_argument("--username", required=True)
    grants.add_argument("--password-file", type=Path, required=True)
    grants.add_argument("--redirect-uri", required=True)
    denied = checks.add_parser("denied", parents=[keycloak])
    denied.add_argument("--denied-token-file", type=Path, required=True)
    denied.add_argument("--claim", choices=COMPARED_CLAIMS, required=True)
    checks.add_parser("expired", parents=[keycloak])
    checks.add_parser("no-secret", help="reads a kubectl list of Secrets and ConfigMaps")
    return result


def run(args: argparse.Namespace) -> None:
    if args.check == "no-secret":
        check_no_secret(json.load(sys.stdin)["items"], args.client_id)
        return
    client = Client(args.keycloak_url, args.issuer, args.client_id)
    token = args.token_file.read_text().strip()
    if args.check == "grants":
        password = args.password_file.read_text()
        check_grants(client, token, User(args.username, password, args.redirect_uri))
    elif args.check == "denied":
        check_denied(client, token, args.denied_token_file.read_text().strip(), args.claim)
    else:
        check_expired(client, token)


def main(argv: list[str] | None = None) -> int:
    try:
        run(parser().parse_args(argv))
    except (CheckFailed, OSError) as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
