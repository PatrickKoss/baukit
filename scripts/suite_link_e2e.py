#!/usr/bin/env python3
"""The suite-link scenario of scripts/trace-e2e.sh.

overlay PRODUCT           adds suite linking to a generated platform product
authorize STATE           starts a link at alpha, approves it at beta, follows the callback
complete STATE            completes that link twice at once and expects one link

authorize and complete read ALPHA_URL, BETA_URL, ALPHA_TOKEN and BETA_TOKEN. The client copies the
Lamport clock of each answer's baukit-trace-clock header into the tracestate of its next request.
"""

from __future__ import annotations

import http.client
import json
import os
import shutil
import sys
import urllib.parse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from http import HTTPStatus
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
MIGRATIONS = REPO / "rust/crates/baukit-suite/migrations"
VECTORS = REPO / "fixtures/suite-events/v1"
PLATFORM_MIGRATION = "004_platform.sql"
REQUEST_TIMEOUT_SECONDS = 30
COMPLETERS = 2
CLOCK_HEADER = "baukit-trace-clock"
SESSION_ROUTES = (
    ("GET", "/suite/peers"),
    ("GET", "/suite/links"),
    ("POST", "/suite/links"),
    ("POST", "/suite/links/requests/{id}/complete"),
    ("GET", "/suite/links/{id}"),
    ("PATCH", "/suite/links/{id}"),
    ("DELETE", "/suite/links/{id}"),
    ("POST", "/suite/links/{id}/test"),
    ("POST", "/suite/links/{id}/reenable"),
    ("POST", "/suite/links/{id}/replay"),
    ("GET", "/suite/links/{id}/deliveries"),
    ("GET", "/suite/authorizations/preview"),
    ("POST", "/suite/authorizations"),
    ("POST", "/suite/authorizations/deny"),
)
PEER_ROUTES = (
    ("GET", "/suite/links/callback"),
    ("POST", "/suite/links/exchange"),
    ("POST", "/suite/links/{remoteLinkId}/revoke"),
    ("POST", "/suite/inbound/{linkId}"),
)


def replace_once(path: Path, old: str, new: str) -> None:
    text = path.read_text()
    if text.count(old) != 1:
        raise SystemExit(f"{path}: expected one {old!r}; the template moved")
    path.write_text(text.replace(old, new))


def access_rules() -> str:
    """The lines of access.rs that let a session and the peer reach the suite routes."""
    rules = [(*route, "SessionOnly") for route in SESSION_ROUTES]
    rules += [(*route, "Public") for route in PEER_ROUTES]
    return "".join(f'    (Method::{method}, "{path}", {who}),\n' for method, path, who in rules)


def overlay(product: Path) -> None:
    backend = product / "backend"
    crate = backend / f"crates/{product.name}-bin"
    source = crate / "src"
    replace_once(
        source / "lib.rs",
        "pub mod platform;\n",
        "pub mod platform;\nmod suite;\nmod adapters {\n    pub mod suite_identity;\n}\n",
    )
    replace_once(
        source / "compose.rs",
        "        routes(deps.api_state.clone()),\n",
        "        routes(deps.api_state.clone())\n"
        "            .merge("
        "crate::suite::router("
        "deps.api_state.erasure.service.store()).await?),\n",
    )
    first_rule = "pub const ROUTES: &[Route] = &[\n"
    replace_once(
        backend / f"crates/{product.name}-api/src/access.rs",
        first_rule,
        first_rule + access_rules(),
    )
    replace_once(
        crate / "Cargo.toml",
        'baukit-suite = { workspace = true, features = ["platform", "postgres"] }',
        "baukit-suite = { workspace = true, "
        'features = ["delivery", "http", "platform", "postgres"] }\ntracing.workspace = true',
    )
    shutil.copy(REPO / "scripts/suite-link-fixture/suite.rs", source)
    (source / "adapters").mkdir(exist_ok=True)
    shutil.copy(REPO / "scripts/suite-link-fixture/adapters/suite_identity.rs", source / "adapters")
    for vector in ("peers.json", "catalog.json"):
        shutil.copy(VECTORS / vector, source / f"suite_{vector}")
        replace_once(
            source / "suite.rs", f"../../fixtures/suite-events/v1/{vector}", f"suite_{vector}"
        )
    taken = max(int(file.name[:4]) for file in (backend / "migrations").glob("*.sql"))
    suite = [file for file in sorted(MIGRATIONS.glob("*.sql")) if file.name != PLATFORM_MIGRATION]
    for number, file in enumerate(suite, start=taken + 1):
        shutil.copy(file, backend / f"migrations/{number:04}_{file.name[4:]}")


class Client:
    def __init__(self, clock: str = "") -> None:
        self.clock = clock

    def send(self, url: str, token: str = "", body: object = None) -> tuple[bytes, str]:
        """The answer's body and Location header."""
        parts = urllib.parse.urlsplit(url)
        headers = {"content-type": "application/json", "tracestate": self.clock}
        if token:
            headers["authorization"] = f"Bearer {token}"
        method, data = ("GET", None) if body is None else ("POST", json.dumps(body))
        connection = http.client.HTTPConnection(parts.netloc, timeout=REQUEST_TIMEOUT_SECONDS)
        with closing(connection):
            connection.request(method, f"{parts.path}?{parts.query}", data, headers)
            answer = connection.getresponse()
            content = answer.read()
        if answer.status >= HTTPStatus.BAD_REQUEST:
            raise SystemExit(f"{url}: {answer.status} {content.decode()}")
        clock = answer.getheader(CLOCK_HEADER)
        if clock is None and parts.path.startswith("/suite/"):
            raise SystemExit(f"{url}: the answer has no {CLOCK_HEADER}")
        self.clock = clock or self.clock
        return content, answer.getheader("location") or ""


def parameters(url: str) -> dict[str, str]:
    return dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(url).query))


def authorize(state: Path) -> None:
    alpha, beta = os.environ["ALPHA_URL"], os.environ["BETA_URL"]
    alpha_for_beta = os.environ["ALPHA_NET_URL"]
    alpha_token, beta_token = os.environ["ALPHA_TOKEN"], os.environ["BETA_TOKEN"]
    client = Client()
    # The first GET /me creates the account.
    client.send(f"{alpha}/me", alpha_token)
    client.send(f"{beta}/me", beta_token)
    start = {"peerApp": "beta", "returnUrl": f"{alpha}/suite/linked", "stateNonce": "nonce"}
    started = json.loads(client.send(f"{alpha}/suite/links", alpha_token, start)[0])
    asked = parameters(started["authorizeUrl"])
    approval = {
        "client": "alpha",
        "state": asked["state"],
        "codeChallenge": asked["code_challenge"],
    }
    approved = json.loads(client.send(f"{beta}/suite/authorizations", beta_token, approval)[0])
    callback = alpha + approved["redirectUrl"].removeprefix(alpha_for_beta)
    answer = parameters(client.send(callback)[1])
    state.write_text(
        json.dumps({"request": answer["request"], "code": answer["code"], "clock": client.clock})
    )


def complete(state: Path) -> None:
    link = json.loads(state.read_text())
    url = f"{os.environ['ALPHA_URL']}/suite/links/requests/{link['request']}/complete"
    token = os.environ["ALPHA_TOKEN"]

    def run(_: int) -> str:
        body, _location = Client(link["clock"]).send(url, token, {"code": link["code"]})
        return str(json.loads(body)["id"])

    with ThreadPoolExecutor(COMPLETERS) as pool:
        links = set(pool.map(run, range(COMPLETERS)))
    if len(links) != 1:
        raise SystemExit(f"{COMPLETERS} completes created {len(links)} links")
    print(f"{COMPLETERS} completes answered with one link")


def main(arguments: list[str]) -> None:
    match arguments:
        case ["overlay", product]:
            overlay(Path(product).resolve())
        case ["authorize", state]:
            authorize(Path(state))
        case ["complete", state]:
            complete(Path(state))
        case _:
            raise SystemExit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
