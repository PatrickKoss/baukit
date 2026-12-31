"""Tells Schemathesis which refusals of schema-valid requests are right, by refusals.py."""

from __future__ import annotations

import json
from collections.abc import Mapping
from datetime import UTC, datetime
from pathlib import Path

import schemathesis
from refusals import Permissions, Refusal, is_beyond_the_schema
from schemathesis.core.transport import CallOutcome

PERMISSIONS = Permissions.from_list(json.loads(Path("backend/permissions.json").read_text()))


@schemathesis.hook
def classify_call_outcome(context, case, response):
    try:
        error = json.loads(response.content)["error"]
    except (ValueError, KeyError, TypeError):
        return None
    refusal = Refusal(
        operation=case.operation.label,
        query=case.query or {},
        body=case.body if isinstance(case.body, Mapping) else {},
        error=error,
        now=datetime.now(UTC),
        permissions=PERMISSIONS,
    )
    return CallOutcome.CONFLICT if is_beyond_the_schema(response.status_code, refusal) else None
