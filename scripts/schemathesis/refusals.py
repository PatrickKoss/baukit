"""The 400 answers of the platform fixture that no JSON schema can foretell.

Each rule names one operation, one error code and the one detail field it covers, and holds only
when the request breaks that rule. Every other 400 to a schema-valid request stays a finding.
"""

from __future__ import annotations

from collections.abc import Callable, Mapping
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from typing import Any

BAD_REQUEST = 400
MAX_ACTIVITY_PERIOD = timedelta(days=92)
MAX_GRANT_LIFETIME = timedelta(days=365)

Values = Mapping[str, Any]


@dataclass(frozen=True)
class Permissions:
    """The permissions of the product, as its `backend/permissions.json` lists them."""

    known: frozenset[str]
    askable: frozenset[str]

    @classmethod
    def from_list(cls, document: Values) -> Permissions:
        entries = document["permissions"]
        return cls(
            known=frozenset(entry["scope"] for entry in entries),
            askable=frozenset(entry["scope"] for entry in entries if entry.get("askable")),
        )


@dataclass(frozen=True)
class Refusal:
    """A request that fits the schema, and the error with which the backend refused it."""

    operation: str
    query: Values
    body: Values
    error: Values
    now: datetime
    permissions: Permissions

    @property
    def details(self) -> Values:
        return self.error.get("details") or {}


def _instant(value: Any) -> datetime | None:
    try:
        parsed = datetime.fromisoformat(value.upper())
    except (AttributeError, ValueError):
        return None
    return parsed if parsed.tzinfo else None


def _period_is_empty_or_too_long(refusal: Refusal) -> bool:
    start, end = _instant(refusal.query.get("from")), _instant(refusal.query.get("to"))
    if start is None or end is None:
        return False
    return not timedelta(0) < end - start <= MAX_ACTIVITY_PERIOD


def _session_and_credential_are_both_wanted(refusal: Refusal) -> bool:
    return refusal.query.get("via") is not None and refusal.query.get("viaId") is not None


def _cursor_was_sent(refusal: Refusal) -> bool:
    return refusal.query.get("cursor") is not None


def _expiry_is_past_or_too_far(refusal: Refusal) -> bool:
    expires_at = _instant(refusal.body.get("expiresAt"))
    if expires_at is None:
        return False
    return not timedelta(0) < expires_at - refusal.now.astimezone(UTC) <= MAX_GRANT_LIFETIME


def _named_permissions_are_unknown(refusal: Refusal) -> bool:
    unknown = set(refusal.body["permissions"]) - refusal.permissions.known
    return bool(unknown) and refusal.details["permissions"] == sorted(unknown)


def _asks_first_for_what_it_cannot(refusal: Refusal) -> bool:
    can_ask = refusal.permissions.askable & set(refusal.body["permissions"])
    return not set(refusal.body.get("askFirst") or ()) <= can_ask


def _objects_were_chosen(refusal: Refusal) -> bool:
    return bool(refusal.body.get("resources"))


Rule = Callable[[Refusal], bool]

ACTIVITY = "GET /me/activity"
SELECTABLE = "GET /selectable/{type}"
NEW_CREDENTIAL = "POST /api-tokens"
CHANGED_GRANT = "PATCH /agent-grants/{id}"

RULES: dict[tuple[str, str, frozenset[str]], Rule] = {
    (ACTIVITY, "validation_failed", frozenset({"from"})): _period_is_empty_or_too_long,
    (ACTIVITY, "validation_failed", frozenset({"via"})): _session_and_credential_are_both_wanted,
    (ACTIVITY, "validation_failed", frozenset({"cursor"})): _cursor_was_sent,
    (SELECTABLE, "validation_failed", frozenset({"cursor"})): _cursor_was_sent,
    (CHANGED_GRANT, "validation_failed", frozenset({"expiresAt"})): _expiry_is_past_or_too_far,
    **{
        (operation, code, fields): rule
        for operation in (NEW_CREDENTIAL, CHANGED_GRANT)
        for code, fields, rule in (
            ("unknown_permission", frozenset({"permissions"}), _named_permissions_are_unknown),
            ("validation_failed", frozenset({"permissions"}), _asks_first_for_what_it_cannot),
            ("invalid_resources", frozenset(), _objects_were_chosen),
        )
    },
}


def is_beyond_the_schema(status: int, refusal: Refusal) -> bool:
    """Returns whether the backend was right to refuse, for a reason the schema cannot state."""
    if status != BAD_REQUEST:
        return False
    key = (refusal.operation, refusal.error.get("code", ""), frozenset(refusal.details))
    rule = RULES.get(key)
    return rule is not None and rule(refusal)
