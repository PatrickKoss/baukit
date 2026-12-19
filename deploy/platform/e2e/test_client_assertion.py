import base64
import contextlib
import hashlib
import importlib.util
import io
import json
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest import mock
from urllib.parse import parse_qs, urlencode, urlsplit

import yaml

E2E = Path(__file__).resolve().parent
SUITE = E2E / "tests/keycloak-client-assertion"
SPEC = importlib.util.spec_from_file_location("client_assertion", E2E / "client_assertion.py")
assert SPEC is not None and SPEC.loader is not None
client_assertion = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = client_assertion
SPEC.loader.exec_module(client_assertion)

ISSUER = "http://keycloak.keycloak.svc.cluster.local:8080/realms/e2e"
CLIENT_ID = "e2e-assertion"
NAMESPACE_ACCOUNTS = "system:serviceaccount:keycloak-client-assertion"
SUBJECT = f"{NAMESPACE_ACCOUNTS}:assertion"
REDIRECT_URI = "https://e2e.lab.example.test/assertion/callback"
PASSWORD = "a generated password"
BASE = "/realms/e2e/protocol/openid-connect"


def service_account_token(sub=SUBJECT, aud=ISSUER, lifetime=600):
    payload = {
        "iss": "https://kubernetes.default.svc.cluster.local",
        "sub": sub,
        "aud": [aud],
        "exp": int(time.time()) + lifetime,
    }
    return f"e30.{client_assertion.base64url(json.dumps(payload).encode())}.signature"


class FakeKeycloak(BaseHTTPRequestHandler):
    """Answers like the realm e2e. `trusting` makes it skip the claim named there."""

    trusting = ""
    active = True
    refusal = (401, "invalid_client")
    code_challenge = ""

    def log_message(self, *args):
        pass

    def reply(self, status, body=b"", headers=()):
        self.send_response(status)
        for key, value in headers:
            self.send_header(key, value)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def reply_json(self, status, document):
        self.reply(status, json.dumps(document).encode())

    def form(self):
        body = self.rfile.read(int(self.headers["content-length"])).decode()
        return {key: values[0] for key, values in parse_qs(body).items()}

    def accepts(self, form):
        if form.get("client_assertion_type") != client_assertion.JWT_BEARER_ASSERTION:
            return False
        claims = client_assertion.claims(form["client_assertion"])
        wrong = {
            "sub": claims["sub"] != SUBJECT,
            "aud": claims["aud"] != [ISSUER],
            "exp": claims["exp"] <= time.time(),
        }
        return not any(value for claim, value in wrong.items() if claim != self.trusting)

    def do_GET(self):
        url = urlsplit(self.path)
        query = {key: values[0] for key, values in parse_qs(url.query).items()}
        assert url.path == f"{BASE}/auth", url.path
        assert query["code_challenge_method"] == "S256"
        type(self).code_challenge = query["code_challenge"]
        action = f"{ISSUER}/login-actions/authenticate?state={query['state']}&amp;tab_id=t"
        page = f'<form id="other" action="/x"></form><form id="kc-form-login" action="{action}">'
        self.reply(
            200,
            page.encode(),
            [
                ("set-cookie", "AUTH_SESSION_ID=one; Path=/realms/e2e/; Secure; HttpOnly"),
                ("set-cookie", "KC_RESTART=two; Path=/realms/e2e/; Secure"),
            ],
        )

    def do_POST(self):
        url, form = urlsplit(self.path), self.form()
        if url.path == "/realms/e2e/login-actions/authenticate":
            self.login(parse_qs(url.query), form)
        elif not self.accepts(form):
            status, code = self.refusal
            self.reply_json(status, {"error": code})
        elif url.path == f"{BASE}/token/introspect":
            active = self.active and form["token"].startswith("access-")
            self.reply_json(200, {"active": active, "client_id": CLIENT_ID})
        else:
            self.token(form)

    def login(self, query, form):
        cookies = self.headers.get("cookie", "")
        if "AUTH_SESSION_ID=one" not in cookies or "KC_RESTART=two" not in cookies:
            self.reply(400, b"cookie not found")
        elif form != {"username": "e2e-user", "password": PASSWORD}:
            self.reply(200, b'<form id="kc-form-login" action="/again">')
        else:
            callback = urlencode({"state": query["state"][0], "iss": ISSUER, "code": "the-code"})
            self.reply(302, headers=[("location", f"{REDIRECT_URI}?{callback}")])

    def token(self, form):
        if form["grant_type"] == "authorization_code":
            digest = hashlib.sha256(form["code_verifier"].encode()).digest()
            challenge = client_assertion.base64url(digest)
            if form["code"] != "the-code" or challenge != self.code_challenge:
                self.reply_json(400, {"error": "invalid_grant"})
                return
        self.reply_json(200, {"access_token": f"access-{form['grant_type']}"})


class KeycloakChecksTest(unittest.TestCase):
    def setUp(self):
        self.handler = type("Handler", (FakeKeycloak,), {})
        server = ThreadingHTTPServer(("127.0.0.1", 0), self.handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.url = f"http://127.0.0.1:{server.server_port}"
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)

    def file(self, name, content):
        path = self.directory / name
        path.write_text(content)
        return str(path)

    def check(self, name, *args, token=None):
        command = ["--client-id", CLIENT_ID, name, "--keycloak-url", self.url, "--issuer", ISSUER]
        command += ["--token-file", self.file("token", token or service_account_token()), *args]
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = client_assertion.main(command)
        return code, out.getvalue(), err.getvalue()

    def grants(self, password=PASSWORD, token=None):
        return self.check(
            "grants",
            *("--username", "e2e-user", "--redirect-uri", REDIRECT_URI),
            *("--password-file", self.file("password", password)),
            token=token,
        )

    def denied(self, token, claim):
        path = self.file("denied", token)
        return self.check("denied", "--denied-token-file", path, "--claim", claim)

    def test_client_credentials_code_exchange_and_introspection_pass(self):
        code, out, err = self.grants()
        self.assertEqual((code, err), (0, ""))
        self.assertIn("PASS: client credentials and introspection", out)
        self.assertIn("PASS: code exchange and introspection", out)

    def test_a_refused_client_fails_the_grants(self):
        code, _, err = self.grants(token=service_account_token(sub="system:serviceaccount:a:b"))
        self.assertEqual(code, 1)
        self.assertIn("client credentials: status 401, error 'invalid_client'", err)

    def test_an_inactive_token_fails_the_grants(self):
        self.handler.active = False
        code, _, err = self.grants()
        self.assertEqual(code, 1)
        self.assertIn("introspection after client credentials", err)

    def test_a_failed_login_fails_the_grants(self):
        code, _, err = self.grants("wrong")
        self.assertEqual(code, 1)
        self.assertIn("the login did not redirect to the client", err)

    def test_another_service_account_and_another_audience_are_refused(self):
        cases = {
            "sub": service_account_token(sub=f"{NAMESPACE_ACCOUNTS}:other"),
            "aud": service_account_token(aud="https://other.example.test"),
        }
        for claim, token in cases.items():
            with self.subTest(claim=claim):
                self.handler.trusting = ""
                code, out, err = self.denied(token, claim)
                self.assertEqual((code, err), (0, ""))
                self.assertIn(f"refuses a token with another '{claim}' with 401", out)
                self.handler.trusting = claim
                code, _, err = self.denied(token, claim)
                self.assertEqual(code, 1)
                self.assertIn("status 200", err)

    def test_another_error_than_invalid_client_is_no_denial(self):
        self.handler.refusal = (500, "server_error")
        code, _, err = self.denied(service_account_token(aud="https://other.example.test"), "aud")
        self.assertEqual(code, 1)
        self.assertIn("status 500", err)

    def test_a_denied_token_must_differ_in_the_named_claim_only(self):
        both = service_account_token(
            sub="system:serviceaccount:a:b", aud="https://other.example.test"
        )
        code, _, err = self.denied(both, "aud")
        self.assertEqual(code, 1)
        self.assertIn("differs in ['sub', 'aud']", err)
        code, _, err = self.denied(service_account_token(), "aud")
        self.assertEqual(code, 1)
        self.assertIn("differs in []", err)

    def test_an_accepted_token_is_refused_once_it_expires(self):
        with mock.patch.object(client_assertion, "EXPIRY_MARGIN_SECONDS", 0):
            code, out, err = self.check("expired", token=service_account_token(lifetime=2))
            self.assertEqual((code, err), (0, ""))
            self.assertIn("refuses the token after its expiry", out)
            self.handler.trusting = "exp"
            code, _, err = self.check("expired", token=service_account_token(lifetime=2))
        self.assertEqual(code, 1)
        self.assertIn("the token after its expiry: status 200", err)

    def test_expired_polls_without_sleeping_full_expiry_margin(self):
        started = time.monotonic()
        with (
            mock.patch.object(client_assertion, "EXPIRY_MARGIN_SECONDS", 60),
            mock.patch.object(client_assertion, "EXPIRY_POLL_SECONDS", 0.1),
        ):
            code, out, err = self.check("expired", token=service_account_token(lifetime=1))
        elapsed = time.monotonic() - started
        self.assertEqual((code, err), (0, ""))
        self.assertIn("refuses the token after its expiry", out)
        self.assertLess(elapsed, 10.0)

    def test_a_token_refused_before_its_expiry_proves_nothing(self):
        token = service_account_token(aud="https://other.example.test")
        code, _, err = self.check("expired", token=token)
        self.assertEqual(code, 1)
        self.assertIn("the token before its expiry", err)


def overlay_realm():
    return json.loads((E2E / "overlay/components/keycloak/realm.json").read_text())


def secret(name, data, namespace="e2e"):
    encoded = {key: base64.b64encode(value.encode()).decode() for key, value in data.items()}
    metadata = {"namespace": namespace, "name": name}
    return {"kind": "Secret", "metadata": metadata, "data": encoded}


def config_map(name, data):
    return {"kind": "ConfigMap", "metadata": {"namespace": "e2e", "name": name}, "data": data}


class NoSecretTest(unittest.TestCase):
    def check(self, *items, realm=None):
        realms = config_map("realms", {"e2e.json": json.dumps(realm or overlay_realm())})
        document = {"items": [realms, secret("db", {"password": "x"}), *items]}
        err = io.StringIO()
        with (
            mock.patch("sys.stdin", io.StringIO(json.dumps(document))),
            contextlib.redirect_stdout(io.StringIO()),
            contextlib.redirect_stderr(err),
        ):
            code = client_assertion.main(["--client-id", CLIENT_ID, "no-secret"])
        return code, err.getvalue()

    def test_the_overlay_realm_holds_no_client_secret(self):
        self.assertEqual(self.check(), (0, ""))

    def test_a_client_secret_is_found_wherever_it_is(self):
        realm = overlay_realm()
        realm["clients"][0]["secret"] = "x"
        cases = {
            "Secret key": [secret("app", {"APP__OAUTH__CLIENT_SECRET": "x"})],
            "ConfigMap key": [config_map("app", {"clientSecret": "x"})],
            "Secret text": [secret("app", {"app.toml": f"id='{CLIENT_ID}'\nclient_secret='x'"})],
            "realm in a Secret": [secret("realm", {"realm.json": json.dumps(realm)})],
        }
        for name, items in cases.items():
            with self.subTest(place=name):
                code, err = self.check(*items)
                self.assertEqual(code, 1)
                self.assertIn(items[0]["metadata"]["name"], err)

    def test_the_realm_file_must_name_the_client_without_a_secret(self):
        realm = overlay_realm()
        realm["clients"] = [c for c in realm["clients"] if c["clientId"] != CLIENT_ID]
        self.assertIn(f"authenticate {CLIENT_ID} with []", self.check(realm=realm)[1])
        realm = overlay_realm()
        for client in realm["clients"]:
            client["clientAuthenticatorType"] = "client-secret"
        self.assertIn("['client-secret']", self.check(realm=realm)[1])

    def test_a_list_without_secrets_proves_nothing(self):
        with (
            mock.patch("sys.stdin", io.StringIO('{"items": []}')),
            contextlib.redirect_stderr(io.StringIO()) as err,
        ):
            self.assertEqual(client_assertion.main(["--client-id", CLIENT_ID, "no-secret"]), 1)
        self.assertIn("want Secrets and ConfigMaps", err.getvalue())


class SuiteTest(unittest.TestCase):
    def test_the_realm_trusts_the_service_account_and_audience_of_the_suite(self):
        realm = overlay_realm()
        [client] = [item for item in realm["clients"] if item["clientId"] == CLIENT_ID]
        [provider] = realm["identityProviders"]
        values = yaml.safe_load((SUITE / "values.yaml").read_text())
        namespace = yaml.safe_load((SUITE / "chainsaw-test.yaml").read_text())["spec"]["namespace"]
        self.assertEqual(
            client["attributes"]["jwt.credential.sub"],
            f"system:serviceaccount:{namespace}:{values['fullnameOverride']}",
        )
        self.assertEqual(client["attributes"]["jwt.credential.issuer"], provider["alias"])
        self.assertEqual(values["serviceAccount"]["projectedToken"]["audience"], ISSUER)
        self.assertEqual(client["redirectUris"], [REDIRECT_URI])


if __name__ == "__main__":
    unittest.main()
