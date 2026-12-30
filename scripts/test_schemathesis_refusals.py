from __future__ import annotations

import sys
import unittest
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).with_name("schemathesis")))

from refusals import Permissions, Refusal, is_beyond_the_schema

ACTIVITY = "GET /me/activity"
SELECTABLE = "GET /selectable/{type}"
CREATE_TOKEN = "POST /api-tokens"
CHANGE_GRANT = "PATCH /agent-grants/{id}"
NOW = datetime(2026, 6, 1, tzinfo=UTC)
PERMISSIONS = Permissions.from_list(
    {
        "permissions": [
            {"scope": "items:read"},
            {"scope": "items:write"},
            {"scope": "items:delete", "askable": True},
        ]
    }
)
MARCH = {"from": "2026-03-01T00:00:00Z", "to": "2026-04-01T00:00:00Z"}
EMPTY = {"from": "2026-03-01T00:00:00Z", "to": "2026-03-01T01:00:00+01:00"}
UNKNOWN = {"permissions": ["a:read", "b:read"]}


def refusal_of(
    operation: str, code: str, details: dict[str, Any] | None, **request: dict[str, Any]
) -> Refusal:
    error = {"code": code, "message": "refused"} | ({"details": details} if details else {})
    query, body = request.get("query", {}), request.get("body", {})
    return Refusal(operation, query, body, error, NOW, PERMISSIONS)


def is_exempt(
    operation: str,
    code: str,
    details: dict[str, Any] | None = None,
    **request: dict[str, Any],
) -> bool:
    return is_beyond_the_schema(400, refusal_of(operation, code, details, **request))


class ActivityRefusalTest(unittest.TestCase):
    def refused(self, field: str, **query: Any) -> bool:
        return is_exempt(ACTIVITY, "validation_failed", {field: "reason"}, query=query)

    def test_only_an_empty_or_too_long_period_may_be_refused(self) -> None:
        for wrong in (
            EMPTY,
            {"from": MARCH["to"], "to": MARCH["from"]},
            {"from": MARCH["from"], "to": "2026-06-01T00:00:01Z"},
            {"from": "0001-01-01T00:00:00+23:00", "to": "9999-12-31T23:59:59.999z"},
        ):
            with self.subTest(wrong):
                self.assertTrue(self.refused("from", **wrong))
        for right in (MARCH, {"from": MARCH["from"], "to": "2026-06-01T00:00:00Z"}, {}):
            with self.subTest(right):
                self.assertFalse(self.refused("from", **right))

    def test_the_filters_are_refused_only_together(self) -> None:
        self.assertTrue(self.refused("via", **MARCH, via="session", viaId="7"))
        self.assertFalse(self.refused("via", **MARCH, via="session"))
        self.assertFalse(self.refused("via", **MARCH, viaId="7"))

    def test_a_cursor_is_refused_only_when_one_was_sent(self) -> None:
        for operation in (ACTIVITY, SELECTABLE):
            details = {"cursor": "invalid"}
            sent = is_exempt(operation, "validation_failed", details, query={"cursor": "x"})
            self.assertTrue(sent)
            self.assertFalse(is_exempt(operation, "validation_failed", details))

    def test_every_other_refusal_of_a_wrong_period_stays_a_finding(self) -> None:
        details = {"from": "reason"}
        code = "validation_failed"
        self.assertFalse(self.refused("action", **EMPTY))
        self.assertFalse(is_exempt(ACTIVITY, code, details | {"to": "reason"}, query=EMPTY))
        self.assertFalse(is_exempt(ACTIVITY, code, query=EMPTY))
        self.assertFalse(is_exempt(ACTIVITY, "bad_request", details, query=EMPTY))
        self.assertFalse(is_exempt("GET /items", code, details, query=EMPTY))
        refusal = refusal_of(ACTIVITY, code, details, query=EMPTY)
        self.assertTrue(is_beyond_the_schema(400, refusal))
        self.assertFalse(is_beyond_the_schema(422, refusal))


class CredentialRefusalTest(unittest.TestCase):
    def test_only_an_expiry_that_is_past_or_too_far_may_be_refused(self) -> None:
        for expires_at, exempt in (
            ("2026-06-01T00:00:00Z", True),
            ("2027-06-01T00:00:01Z", True),
            ("2026-06-01T00:00:01Z", False),
            ("2027-06-01T00:00:00Z", False),
            ("tomorrow", False),
        ):
            with self.subTest(expires_at):
                details = {"expiresAt": "reason"}
                body = {"expiresAt": expires_at}
                refused = is_exempt(CHANGE_GRANT, "validation_failed", details, body=body)
                self.assertEqual(refused, exempt)
                self.assertFalse(is_exempt(CREATE_TOKEN, "validation_failed", details, body=body))

    def test_an_unknown_permission_must_be_named_exactly(self) -> None:
        body = {"permissions": ["b:read", "items:read", "a:read"]}
        for operation in (CREATE_TOKEN, CHANGE_GRANT):
            self.assertTrue(is_exempt(operation, "unknown_permission", UNKNOWN, body=body))
            for named in (["a:read"], ["a:read", "b:read", "items:read"]):
                details = {"permissions": named}
                self.assertFalse(is_exempt(operation, "unknown_permission", details, body=body))

    def test_permissions_are_refused_only_when_the_agent_cannot_ask_for_one(self) -> None:
        details = {"permissions": "reason"}
        for permissions, ask_first, exempt in (
            (["items:read", "items:delete"], ["items:read"], True),
            (["items:read"], ["items:delete"], True),
            (["items:delete"], ["items:delete"], False),
            (["items:read"], None, False),
        ):
            with self.subTest(permissions=permissions, ask_first=ask_first):
                body = {"permissions": permissions, "askFirst": ask_first}
                refused = is_exempt(CREATE_TOKEN, "validation_failed", details, body=body)
                self.assertEqual(refused, exempt)

    def test_objects_are_refused_only_when_some_were_chosen(self) -> None:
        for resources, exempt in (({"item": ["7"]}, True), ({}, False), (None, False)):
            body = {"permissions": ["items:read"], "resources": resources}
            self.assertEqual(is_exempt(CREATE_TOKEN, "invalid_resources", body=body), exempt)


if __name__ == "__main__":
    unittest.main()
