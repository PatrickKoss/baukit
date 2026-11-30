#!/usr/bin/env python3
"""Write an OpenVEX document for the advisories that osv-scanner and cargo-deny ignore.

Every osv-scanner `[[IgnoredVulns]]` entry needs an `ignoreUntil` date that has not passed. A
cargo-deny ignore carries no date, so it takes the date of the osv-scanner entry with the same id;
a deny ignore without one fails as undated. Each ignore becomes one `affected` statement: the
advisory has no fix, and its action statement is the ignore's reason and expiry date.
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path

OPENVEX_CONTEXT = "https://openvex.dev/ns/v0.2.0"
DEFAULT_AUTHOR = "baukit release"


class IgnoreError(ValueError):
    """An ignore entry cannot become a VEX statement."""


@dataclass(frozen=True)
class AcceptedAdvisory:
    advisory: str
    until: dt.date
    reasons: tuple[str, ...]
    sources: tuple[str, ...]


def _load(path: Path) -> dict:
    with path.open("rb") as handle:
        return tomllib.load(handle)


def _as_date(value: object) -> dt.date | None:
    if isinstance(value, dt.datetime):
        return value.date()
    if isinstance(value, dt.date):
        return value
    if isinstance(value, str):
        try:
            return dt.date.fromisoformat(value[:10])
        except ValueError:
            return None
    return None


def osv_ignores(path: Path) -> list[tuple[str, dt.date | None, str]]:
    entries = _load(path).get("IgnoredVulns", [])
    return [
        (str(entry.get("id", "")), _as_date(entry.get("ignoreUntil")), str(entry.get("reason", "")))
        for entry in entries
    ]


def deny_ignores(path: Path) -> list[tuple[str, str]]:
    entries = _load(path).get("advisories", {}).get("ignore", [])
    ignores = []
    for entry in entries:
        if isinstance(entry, str):
            ignores.append((entry, ""))
        else:
            ignores.append((str(entry.get("id", "")), str(entry.get("reason", ""))))
    return ignores


def collect(
    osv_files: list[Path], deny_files: list[Path], today: dt.date
) -> list[AcceptedAdvisory]:
    errors: list[str] = []
    dated: dict[str, AcceptedAdvisory] = {}
    for path in osv_files:
        for advisory, until, reason in osv_ignores(path):
            if not advisory:
                errors.append(f"{path}: ignore entry without an id")
                continue
            if until is None:
                errors.append(f"{path}: {advisory} has no ignoreUntil date")
                continue
            if until < today:
                errors.append(f"{path}: {advisory} expired on {until.isoformat()}")
                continue
            dated[advisory] = _merge(dated.get(advisory), advisory, until, reason, str(path))
    accepted = dict(dated)
    for path in deny_files:
        for advisory, reason in deny_ignores(path):
            known = dated.get(advisory)
            if known is None:
                errors.append(
                    f"{path}: {advisory} has no date; add a dated osv-scanner.toml entry for it"
                )
                continue
            accepted[advisory] = _merge(
                accepted[advisory], advisory, known.until, reason, str(path)
            )
    if errors:
        raise IgnoreError("\n".join(errors))
    return [accepted[key] for key in sorted(accepted)]


def _merge(
    known: AcceptedAdvisory | None, advisory: str, until: dt.date, reason: str, source: str
) -> AcceptedAdvisory:
    if known is None:
        return AcceptedAdvisory(advisory, until, (reason,) if reason else (), (source,))
    reasons = known.reasons + ((reason,) if reason and reason not in known.reasons else ())
    return AcceptedAdvisory(advisory, min(known.until, until), reasons, known.sources + (source,))


def statement(entry: AcceptedAdvisory, products: list[str], timestamp: str) -> dict:
    reason = " ".join(entry.reasons) or "No reason recorded."
    return {
        "vulnerability": {"name": entry.advisory},
        "products": [{"@id": product} for product in products],
        "status": "affected",
        "action_statement": f"Accepted until {entry.until.isoformat()}: {reason}",
        "status_notes": f"Ignored until {entry.until.isoformat()} in {', '.join(entry.sources)}.",
        "timestamp": timestamp,
    }


def document(
    entries: list[AcceptedAdvisory], products: list[str], author: str, timestamp: str
) -> dict:
    statements = [statement(entry, products, timestamp) for entry in entries]
    digest = hashlib.sha256(
        json.dumps([products, statements], sort_keys=True).encode()
    ).hexdigest()
    return {
        "@context": OPENVEX_CONTEXT,
        "@id": f"https://openvex.dev/docs/public/vex-{digest}",
        "author": author,
        "timestamp": timestamp,
        "version": 1,
        "statements": statements,
    }


def parse_arguments(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--osv", type=Path, action="append", default=[], help="osv-scanner.toml")
    parser.add_argument("--deny", type=Path, action="append", default=[], help="deny.toml")
    parser.add_argument(
        "--product", action="append", required=True, help="product purl the statements cover"
    )
    parser.add_argument("--author", default=DEFAULT_AUTHOR)
    parser.add_argument("--today", type=dt.date.fromisoformat, default=None)
    parser.add_argument("--output", type=Path, help="write here instead of stdout")
    return parser.parse_args(argv)


def main(argv: list[str]) -> int:
    arguments = parse_arguments(argv)
    now = dt.datetime.now(dt.UTC).replace(microsecond=0)
    today = arguments.today or now.date()
    try:
        entries = collect(arguments.osv, arguments.deny, today)
    except IgnoreError as error:
        print(error, file=sys.stderr)
        return 1
    timestamp = now.isoformat().replace("+00:00", "Z")
    rendered = json.dumps(
        document(entries, arguments.product, arguments.author, timestamp), indent=2
    )
    if arguments.output:
        arguments.output.write_text(rendered + "\n", encoding="utf-8")
    else:
        print(rendered)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
