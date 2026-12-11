"""Checks that a forced-error request's trace reaches Tempo through the OTel Collector.

Runs from trace-fixture.sh `otlp` against port-forwards to the trace fixture's API and to Tempo.
It sends `GET /sync/items` with a cursor past the owner's revision counter. The API answers 409
`resync_required` after the SyncPull guard emitted its `Begin` protocol event with `resync` true.
The trace id comes from the `traceparent` response header. The check then polls Tempo until the
trace holds the 409 server span and that `baukit.protocol` span event, or the timeout passes.
"""

from __future__ import annotations

import argparse
import http.client
import json
import sys
import time
import urllib.parse
import uuid
from collections.abc import Iterable, Iterator
from http import HTTPStatus

PROTOCOL_EVENT = "baukit.protocol"
FORCED_STATUS = HTTPStatus.CONFLICT
CURSOR_PAST_EVERY_COUNTER = 2**62
REQUEST_TIMEOUT_SECONDS = 10
POLL_SECONDS = 3
TRACEPARENT_FIELDS = 4
TRACE_ID_HEX_DIGITS = 32
SAMPLED_FLAG = 0x01


class CheckFailed(Exception):
    """The forced-error trace did not reach Tempo as expected."""


def get(url: str, path: str, headers: dict[str, str] | None = None) -> tuple[int, dict, bytes]:
    target = urllib.parse.urlsplit(url)
    connection = http.client.HTTPConnection(target.netloc, timeout=REQUEST_TIMEOUT_SECONDS)
    try:
        connection.request("GET", path, headers=headers or {})
        response = connection.getresponse()
        return response.status, {k.lower(): v for k, v in response.getheaders()}, response.read()
    finally:
        connection.close()


def trace_id_from(traceparent: str) -> str:
    parts = traceparent.split("-")
    if len(parts) != TRACEPARENT_FIELDS or len(parts[1]) != TRACE_ID_HEX_DIGITS:
        raise CheckFailed(f"malformed traceparent {traceparent!r}")
    if not int(parts[3], 16) & SAMPLED_FLAG:
        raise CheckFailed(f"the API did not sample the forced-error request: {traceparent}")
    return parts[1]


def force_error(api_url: str) -> str:
    query = urllib.parse.urlencode(
        {"afterRevision": CURSOR_PAST_EVERY_COUNTER, "limit": 2, "deviceId": str(uuid.uuid4())}
    )
    status, headers, _ = get(api_url, f"/sync/items?{query}")
    if status != FORCED_STATUS:
        raise CheckFailed(f"GET /sync/items with a stale cursor answered {status}, want 409")
    traceparent = headers.get("traceparent")
    if not traceparent:
        raise CheckFailed("the 409 response carries no traceparent header")
    return trace_id_from(traceparent)


def attribute_values(attributes: Iterable[dict]) -> dict[str, object]:
    values: dict[str, object] = {}
    for attribute in attributes:
        value = attribute.get("value", {})
        values[attribute.get("key", "")] = next(iter(value.values()), None) if value else None
    return values


def spans(trace: dict) -> Iterator[dict]:
    body = trace.get("trace", trace)
    for resource in body.get("resourceSpans", body.get("batches", [])):
        for scope in resource.get("scopeSpans", resource.get("instrumentationLibrarySpans", [])):
            yield from scope.get("spans", [])


def missing_parts(trace: dict) -> list[str]:
    """What the forced-error trace still lacks; empty once it is complete."""
    found = list(spans(trace))
    statuses = {
        str(attribute_values(s.get("attributes", [])).get("http.response.status_code"))
        for s in found
    }
    events = [
        attribute_values(event.get("attributes", []))
        for span in found
        for event in span.get("events", [])
        if event.get("name") == PROTOCOL_EVENT
    ]
    begins = [
        e
        for e in events
        if e.get("protocol.model") == "SyncPull" and e.get("protocol.event") == "Begin"
    ]
    missing = []
    if str(int(FORCED_STATUS)) not in statuses:
        missing.append("a span with http.response.status_code 409")
    if not any(e.get("protocol.resync") in (True, "true") for e in begins):
        missing.append(f"a {PROTOCOL_EVENT} event SyncPull/Begin with protocol.resync true")
    return missing


def await_trace(tempo_url: str, trace_id: str, timeout: float) -> dict:
    deadline = time.monotonic() + timeout
    last = "Tempo never answered"
    while True:
        status, _, body = get(tempo_url, f"/api/v2/traces/{trace_id}")
        if status == HTTPStatus.OK:
            trace = json.loads(body)
            missing = missing_parts(trace)
            if not missing:
                return trace
            last = "the trace lacks " + "; ".join(missing)
        else:
            last = f"Tempo answered {status}"
        if time.monotonic() >= deadline:
            raise CheckFailed(f"trace {trace_id} after {timeout:.0f}s: {last}")
        time.sleep(POLL_SECONDS)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--api-url", required=True)
    parser.add_argument("--tempo-url", required=True)
    parser.add_argument("--timeout", type=float, default=120)
    args = parser.parse_args(argv)
    try:
        trace_id = force_error(args.api_url)
        await_trace(args.tempo_url, trace_id, args.timeout)
    except (CheckFailed, OSError, http.client.HTTPException) as error:
        print(f"otlp check failed: {error}", file=sys.stderr)
        return 1
    print(f"trace {trace_id} reached Tempo with its 409 span and SyncPull Begin event")
    return 0


if __name__ == "__main__":
    sys.exit(main())
