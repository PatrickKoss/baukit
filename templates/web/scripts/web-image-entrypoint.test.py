import base64
import json
import os
import shutil
import tempfile
import unittest
from html.parser import HTMLParser
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
ENTRYPOINT = ROOT / "web/nginx/30-baukit-runtime.sh"
RUNTIME_VALUES = ROOT / "web/nginx/runtime-values.conf"
SPEC = """# comment
API_URL url required apiUrl
POSTHOG_HOST url optional posthogHost
OFFLINE bool optional offline
SCOPES scopes optional scopes
CLIENT pattern:client_[a-z]+ optional client
"""
TEMPLATE = """default-src 'self'
connect-src 'self' @API_URL@ @POSTHOG_HOST@
img-src @POSTHOG_HOST@
frame-ancestors 'none'
upgrade-insecure-requests
"""
PAGE = "<!doctype html>\n<title>App</title>\n"
API = "https://api.example.test/v1"
LOCAL_ISSUER = "https://id.lab.example.test/realms/lab"


class EntrypointTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.product = self.root / "product.d"
        self.product.mkdir()
        self.spec = self.root / "runtime-values.conf"
        self.spec.write_text(SPEC)
        self.template = self.root / "csp-template.txt"
        self.template.write_text(TEMPLATE)
        self.page = self.root / "index.html"
        self.page.write_text(PAGE)
        self.out = self.root / "out"

    def start(self, spec=None, **values):
        env = {
            key: value
            for key, value in os.environ.items()
            if key in ("PATH", "LANG", "LC_ALL", "HOME")
        }
        env.update(
            BAUKIT_RUNTIME_SPEC=str(spec or self.spec),
            BAUKIT_PRODUCT_DIR=str(self.product),
            BAUKIT_CSP_TEMPLATE=str(self.template),
            BAUKIT_HTML_FILE=str(self.page),
            BAUKIT_RUNTIME_DIR=str(self.out),
        )
        env.update({f"BAUKIT_WEB_{key}": value for key, value in values.items()})
        return run_process(
            ["sh", str(ENTRYPOINT)],
            capture_output=True,
            text=True,
            check=False,
            env=env,
            timeout=60,
        )

    def started(self, **values):
        result = self.start(**values)
        self.assertEqual(result.returncode, 0, result.stderr)
        config = json.loads((self.out / "runtime-config.json").read_text())
        header = (self.out / "csp.conf").read_text()
        prefix = 'add_header Content-Security-Policy "'
        self.assertTrue(header.startswith(prefix), header)
        self.assertTrue(header.endswith('" always;\n'), header)
        return config, header[len(prefix) : -len('" always;\n')], result

    def assert_refused(self, message, spec=None, **values):
        shutil.rmtree(self.out, ignore_errors=True)
        result = self.start(spec=spec, **values)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn(message, result.stderr)
        self.assertFalse((self.out / "csp.conf").exists())
        self.assertFalse((self.out / "runtime-config.json").exists())
        self.assertFalse((self.out / "index.html").exists())

    def test_set_values_fill_the_json_and_the_policy(self):
        config, policy, _ = self.started(
            API_URL=API,
            POSTHOG_HOST="https://EU.posthog.example.test:443/ingest",
            OFFLINE="false",
            SCOPES="openid profile",
            CLIENT="client_web",
        )
        self.assertEqual(
            config,
            {
                "apiUrl": API,
                "posthogHost": "https://EU.posthog.example.test:443/ingest",
                "offline": False,
                "scopes": "openid profile",
                "client": "client_web",
            },
        )
        self.assertEqual(
            policy,
            "default-src 'self'; "
            "connect-src 'self' https://api.example.test https://eu.posthog.example.test; "
            "img-src https://eu.posthog.example.test; "
            "frame-ancestors 'none'; upgrade-insecure-requests",
        )

    def test_unset_values_stay_out_of_the_json_and_the_policy(self):
        config, policy, _ = self.started(API_URL=API, POSTHOG_HOST="")
        self.assertEqual(config, {"apiUrl": API})
        self.assertIn("connect-src 'self' https://api.example.test;", policy)
        self.assertIn("img-src 'none';", policy)

    def test_a_missing_required_value_names_the_variable(self):
        self.assert_refused("BAUKIT_WEB_API_URL is required")

    def test_the_template_list_requires_the_api_url(self):
        self.assert_refused("BAUKIT_WEB_API_URL is required", spec=RUNTIME_VALUES)

    def test_a_value_that_could_break_the_header_is_refused(self):
        for value in ("https://x;y", "https://x y", "https://x,y", "api.example.test", "ftp://x"):
            with self.subTest(value=value):
                self.assert_refused(
                    "BAUKIT_WEB_API_URL must be an absolute http(s) URL", API_URL=value
                )

    def test_quotes_backslashes_and_newlines_are_refused(self):
        self.assert_refused("BAUKIT_WEB_CLIENT contains a quote", API_URL=API, CLIENT='client_"a')
        self.assert_refused("BAUKIT_WEB_CLIENT contains a quote", API_URL=API, CLIENT="client_\\a")
        self.assert_refused(
            "BAUKIT_WEB_CLIENT contains a newline", API_URL=API, CLIENT="client_a\nb"
        )

    def test_a_permissive_product_pattern_cannot_break_the_json(self):
        (self.product / "notes.values").write_text("NOTE pattern:.+ optional note\n")
        for value in ('a","admin":true,"x":"', "a\\u0022b", "a\tb", "a\x7fb"):
            with self.subTest(value=value):
                self.assert_refused(
                    "BAUKIT_WEB_NOTE contains a quote, backslash or control character",
                    API_URL=API,
                    NOTE=value,
                )
        config, _, _ = self.started(API_URL=API, NOTE="it's <b>$5</b> & more")
        self.assertEqual(config["note"], "it's <b>$5</b> & more")

    def test_a_pattern_value_never_reaches_the_policy(self):
        (self.product / "notes.values").write_text("NOTE pattern:.+ optional note\n")
        self.template.write_text("connect-src 'self' @NOTE@\n")
        _, policy, _ = self.started(API_URL=API, NOTE="https://evil.example.test")
        self.assertEqual(policy, "connect-src 'self'")

    def test_http_needs_an_explicit_opt_in_and_drops_the_upgrade(self):
        local = "http://localhost:8180"
        self.assert_refused("BAUKIT_WEB_API_URL must use https", API_URL=local)
        self.assert_refused(
            "BAUKIT_WEB_ALLOW_HTTP must be true or false", API_URL=API, ALLOW_HTTP="yes"
        )
        config, policy, _ = self.started(API_URL=local, ALLOW_HTTP="true")
        self.assertEqual(config, {"apiUrl": local})
        self.assertIn("connect-src 'self' http://localhost:8180;", policy)
        self.assertNotIn("upgrade-insecure-requests", policy)

    def test_kinds_reject_values_of_the_wrong_shape(self):
        self.assert_refused("BAUKIT_WEB_OFFLINE must be true or false", API_URL=API, OFFLINE="yes")
        self.assert_refused(
            "BAUKIT_WEB_SCOPES must be scopes", API_URL=API, SCOPES="openid  profile"
        )
        self.assert_refused(
            "BAUKIT_WEB_CLIENT must match client_[a-z]+", API_URL=API, CLIENT="other"
        )

    def test_a_clerk_key_fills_its_frontend_api_origin(self):
        self.spec.write_text(SPEC + "CLERK_KEY clerk-key required clerkKey\n")
        self.template.write_text("connect-src 'self' @CLERK_KEY@\n")
        encoded = base64.b64encode(b"clerk.example.test$").decode().rstrip("=")
        config, policy, _ = self.started(API_URL=API, CLERK_KEY=f"pk_live_{encoded}")
        self.assertEqual(config["clerkKey"], f"pk_live_{encoded}")
        self.assertEqual(policy, "connect-src 'self' https://clerk.example.test")
        self.assert_refused(
            "BAUKIT_WEB_CLERK_KEY must be a Clerk publishable key",
            API_URL=API,
            CLERK_KEY="sk_live_abc",
        )
        bad_host = base64.b64encode(b"clerk.example.test/x$").decode()
        self.assert_refused(
            "BAUKIT_WEB_CLERK_KEY does not encode a Clerk frontend API host",
            API_URL=API,
            CLERK_KEY=f"pk_test_{bad_host}",
        )

    def declare_local_sign_in(self):
        self.spec.write_text(
            SPEC
            + "ENVIRONMENT pattern:local|testing|staging|production optional environment\n"
            + "LOCAL_OIDC_ISSUER url optional localOidcIssuer\n"
            + "VENDOR_ID pattern:vendor_[a-z]+ required-unless:LOCAL_OIDC_ISSUER vendorId\n"
        )
        self.template.write_text("connect-src 'self' @LOCAL_OIDC_ISSUER@\n")

    def test_a_local_issuer_replaces_the_vendor_value_outside_production(self):
        self.declare_local_sign_in()
        for environment in ("local", "testing"):
            with self.subTest(environment=environment):
                config, policy, _ = self.started(
                    API_URL=API, ENVIRONMENT=environment, LOCAL_OIDC_ISSUER=LOCAL_ISSUER
                )
                self.assertEqual(
                    config,
                    {
                        "apiUrl": API,
                        "environment": environment,
                        "localOidcIssuer": LOCAL_ISSUER,
                    },
                )
                self.assertEqual(policy, "connect-src 'self' https://id.lab.example.test")

    def test_without_a_local_issuer_the_vendor_value_is_required(self):
        self.declare_local_sign_in()
        for issuer in ({}, {"LOCAL_OIDC_ISSUER": ""}):
            with self.subTest(issuer=issuer):
                self.assert_refused(
                    "BAUKIT_WEB_VENDOR_ID is required unless BAUKIT_WEB_LOCAL_OIDC_ISSUER is set",
                    API_URL=API,
                    ENVIRONMENT="testing",
                    **issuer,
                )
        config, policy, _ = self.started(
            API_URL=API, ENVIRONMENT="production", VENDOR_ID="vendor_a"
        )
        self.assertEqual(config["vendorId"], "vendor_a")
        self.assertEqual(policy, "connect-src 'self'")

    def test_a_local_issuer_is_refused_unless_the_environment_allows_it(self):
        self.declare_local_sign_in()
        message = "BAUKIT_WEB_LOCAL_OIDC_ISSUER needs BAUKIT_WEB_ENVIRONMENT to be local or testing"
        for environment in (
            {"ENVIRONMENT": "production"},
            {"ENVIRONMENT": "staging"},
            {"ENVIRONMENT": ""},
            {},
        ):
            for vendor in ({}, {"VENDOR_ID": "vendor_a"}):
                with self.subTest(environment=environment, vendor=vendor):
                    self.assert_refused(
                        message,
                        API_URL=API,
                        LOCAL_OIDC_ISSUER=LOCAL_ISSUER,
                        **environment,
                        **vendor,
                    )

    def test_the_shipped_list_names_the_environment(self):
        self.assertIn(
            "ENVIRONMENT pattern:local|testing|staging|production optional environment\n",
            RUNTIME_VALUES.read_text(),
        )

    def opener_policy(self):
        return (self.out / "opener-policy.conf").read_text()

    def test_every_page_is_isolated_unless_the_product_signs_in_through_a_popup(self):
        strict = 'add_header Cross-Origin-Opener-Policy "same-origin" always;\n'
        popup = "add_header Cross-Origin-Opener-Policy $baukit_popup_opener_policy always;\n"
        self.started(API_URL=API, POPUP_SIGN_IN="true")
        self.assertEqual(self.opener_policy(), strict)
        self.spec.write_text(SPEC + "POPUP_SIGN_IN bool optional popupSignIn\n")
        for values, header in (
            ({}, strict),
            ({"POPUP_SIGN_IN": "false"}, strict),
            ({"POPUP_SIGN_IN": "true"}, popup),
        ):
            with self.subTest(values=values):
                self.started(API_URL=API, **values)
                self.assertEqual(self.opener_policy(), header)
        self.assert_refused(
            "BAUKIT_WEB_POPUP_SIGN_IN must be true or false", API_URL=API, POPUP_SIGN_IN="1"
        )

    def test_the_shipped_list_names_popup_sign_in(self):
        self.assertIn("POPUP_SIGN_IN bool optional popupSignIn\n", RUNTIME_VALUES.read_text())

    def test_product_values_extend_the_list(self):
        (self.product / "maps.values").write_text("MAPS_URL url required mapsUrl\n")
        (self.product / "routes.conf").write_text("location /x { return 404; }\n")
        self.template.write_text("connect-src 'self' @MAPS_URL@\n")
        self.assert_refused("BAUKIT_WEB_MAPS_URL is required", API_URL=API)
        config, policy, _ = self.started(API_URL=API, MAPS_URL="https://maps.example.test/tiles")
        self.assertEqual(config["mapsUrl"], "https://maps.example.test/tiles")
        self.assertEqual(policy, "connect-src 'self' https://maps.example.test")

    def test_undeclared_variables_only_warn(self):
        _, _, result = self.started(API_URL=API, LEGACY_FLAG="1")
        self.assertIn("ignoring BAUKIT_WEB_LEGACY_FLAG", result.stderr)

    def test_a_template_slot_without_a_runtime_value_is_refused(self):
        self.template.write_text("connect-src 'self' @UNKNOWN@\n")
        self.assert_refused(
            "the CSP template uses @UNKNOWN@, which no runtime value declares", API_URL=API
        )

    def test_a_broken_value_list_is_refused(self):
        for line, message in (
            ("api_url url required apiUrl", "not upper snake case"),
            ("EXTRA link optional extra", "unknown kind link"),
            ("EXTRA url maybe extra", "must be required, optional or required-unless:<NAME>"),
            ("EXTRA url required-unless: extra", "must be required, optional or required-unless"),
            ("EXTRA url required-unless:OTHER extra", "must list OTHER on an earlier line"),
            ("EXTRA url optional extra-key", "invalid JSON key"),
            ("EXTRA url optional extra more", "extra columns"),
            ("API_URL url optional apiUrl", "API_URL is listed twice"),
        ):
            with self.subTest(line=line):
                self.spec.write_text(SPEC + line + "\n")
                self.assert_refused(message, API_URL=API)

    def served_page(self, page, **values):
        self.page.write_text(page)
        self.started(API_URL=API, **values)
        return (self.out / "index.html").read_text()

    def test_a_page_without_slots_is_served_unchanged(self):
        page = "<!DOCTYPE html>\n<style>a{}</style><p>a@b.example &amp; \\n ü @me@</p>\n"
        self.assertEqual(self.served_page(page), page)

    def test_runtime_values_fill_the_page(self):
        page = '<meta property="og:image" content="@POSTHOG_HOST@/og.png">\n'
        self.assertEqual(
            self.served_page(page, POSTHOG_HOST="https://app.example.test/a?b&c"),
            '<meta property="og:image" content="https://app.example.test/a?b&amp;c/og.png">\n',
        )
        self.assertEqual(self.served_page(page), '<meta property="og:image" content="/og.png">\n')

    def test_a_value_cannot_add_markup_to_the_page(self):
        (self.product / "notes.values").write_text("NOTE pattern:.+ optional note\n")
        note = "'><script>alert(`1`)</script> onload=x @API_URL@ &amp;"
        page = self.served_page("<a title='@NOTE@' rel=@NOTE@ id=x>@NOTE@</a>\n", NOTE=note)
        parsed = []
        parser = HTMLParser()
        parser.handle_starttag = lambda tag, attributes: parsed.append((tag, attributes))
        parser.handle_data = parsed.append
        parser.feed(page)
        parser.close()
        self.assertEqual(parsed, [("a", [("title", note), ("rel", note), ("id", "x")]), note, "\n"])

    def test_scripts_and_styles_keep_the_text_their_hash_covers(self):
        page = (
            "<script>const a = '@API_URL@';\n</script><p>@API_URL@</p>"
            "<STYLE media=all>@API_URL@</STYLE><script type=module>'@OTHER@'</script>\n"
        )
        self.assertEqual(self.served_page(page), page.replace("<p>@API_URL@", f"<p>{API}"))

    def test_a_tag_named_in_a_comment_starts_no_script(self):
        page = (
            "<!-- before <script> @OTHER@ --><title>@API_URL@</title><script>'@API_URL@'</script>\n"
        )
        self.assertEqual(self.served_page(page), page.replace("<title>@API_URL@", f"<title>{API}"))

    def test_a_page_slot_without_a_runtime_value_is_refused(self):
        self.page.write_text("<p>@UNKNOWN@</p>\n")
        self.assert_refused(
            "index.html uses @UNKNOWN@, which no runtime value declares", API_URL=API
        )

    def test_a_missing_page_is_refused(self):
        self.page.unlink()
        self.assert_refused("missing page", API_URL=API)

    def test_a_missing_template_is_refused(self):
        self.template.unlink()
        self.assert_refused("missing CSP template", API_URL=API)


if __name__ == "__main__":
    unittest.main()
