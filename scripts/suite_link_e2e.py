#!/usr/bin/env python3
"""The suite-link scenario of scripts/trace-e2e.sh.

overlay PRODUCT           adds suite linking to a generated platform product
authorize STATE           starts a link at alpha, approves it at beta, follows the callback
complete STATE            completes that link twice at once and expects one link

authorize and complete read ALPHA_URL, BETA_URL, ALPHA_TOKEN and BETA_TOKEN. The client copies the
Lamport clock of each answer's tracestate into its next request.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import urllib.error
import urllib.parse
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from http import HTTPStatus
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
MIGRATIONS = REPO / "rust/crates/baukit-suite/migrations"
VECTORS = REPO / "fixtures/suite-events/v1"
PLATFORM_MIGRATION = "004_platform.sql"
REQUEST_TIMEOUT_SECONDS = 30
COMPLETERS = 2


def replace_once(path: Path, old: str, new: str) -> None:
    text = path.read_text()
    if text.count(old) != 1:
        raise SystemExit(f"{path}: expected one {old!r}; the template moved")
    path.write_text(text.replace(old, new))


def overlay(product: Path) -> None:
    backend = product / "backend"
    crate = backend / f"crates/{product.name}-bin"
    source = crate / "src"
    replace_once(source / "lib.rs", "pub mod platform;\n", "pub mod platform;\nmod suite;\n")
    replace_once(
        source / "compose.rs",
        "routes(deps.api_state.clone()).merge(",
        "routes(deps.api_state.clone()).merge(crate::suite::router(&deps.pool)?).merge(",
    )
    replace_once(
        crate / "Cargo.toml",
        'baukit-suite = { workspace = true, features = ["platform", "postgres"] }',
        "baukit-suite = { workspace = true, "
        'features = ["delivery", "http", "platform", "postgres"] }',
    )
    shutil.copy(REPO / "scripts/suite-link-fixture/suite.rs", source)
    shutil.copy(VECTORS / "peers.json", source / "suite_peers.json")
    shutil.copy(VECTORS / "catalog.json", source / "suite_catalog.json")
    taken = max(int(file.name[:4]) for file in (backend / "migrations").glob("*.sql"))
    suite = [file for file in sorted(MIGRATIONS.glob("*.sql")) if file.name != PLATFORM_MIGRATION]
    for number, file in enumerate(suite, start=taken + 1):
        shutil.copy(file, backend / f"migrations/{number:04}_{file.name[4:]}")


def refresh_lockfile(product: Path) -> None:
    """The image builds with --locked, and the overlay's features add dependencies."""
    manifest = product / "backend/Cargo.toml"
    subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--manifest-path", str(manifest)],
        check=True,
        stdout=subprocess.DEVNULL,
    )


class KeepRedirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_: object) -> None:
        return None


class Client:
    def __init__(self, clock: str = "") -> None:
        self.clock = clock
        self.opener = urllib.request.build_opener(KeepRedirects())

    def send(self, url: str, token: str = "", body: object = None) -> tuple[bytes, str]:
        """The answer's body and Location header."""
        request = urllib.request.Request(
            url,
            data=None if body is None else json.dumps(body).encode(),
            headers={"content-type": "application/json", "tracestate": self.clock},
        )
        if token:
            request.add_header("authorization", f"Bearer {token}")
        try:
            answer = self.opener.open(request, timeout=REQUEST_TIMEOUT_SECONDS)
        except urllib.error.HTTPError as error:
            if error.code != HTTPStatus.SEE_OTHER:
                raise SystemExit(f"{url}: {error.code} {error.read().decode()}") from error
            answer = error
        with answer:
            self.clock = answer.headers.get("tracestate") or self.clock
            return answer.read(), answer.headers.get("location") or ""


def parameters(url: str) -> dict[str, str]:
    return dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(url).query))


def authorize(state: Path) -> None:
    alpha, beta = os.environ["ALPHA_URL"], os.environ["BETA_URL"]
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
    answer = parameters(client.send(approved["redirectUrl"])[1])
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
            refresh_lockfile(Path(product).resolve())
        case ["authorize", state]:
            authorize(Path(state))
        case ["complete", state]:
            complete(Path(state))
        case _:
            raise SystemExit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
