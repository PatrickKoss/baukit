"""Checks that a request to one Flagger track lands in Tempo tagged with that track's workload.

Runs from tests/canary against a port-forward to one echo pod and one to Tempo. It sends
`GET /traced` with a fresh sampled traceparent and the collector's Service IP. The echo pod posts a
server span for that trace to the collector, whose k8sattributes processor adds the pod's
`baukit.dev/workload` label as the resource attribute `baukit.workload`. The check polls Tempo until
the trace holds a span whose resource carries the expected workload, or the timeout passes.
"""

from __future__ import annotations

import argparse
import http.client
import json
import secrets
import sys
import time
import urllib.parse
from collections.abc import Iterator
from http import HTTPStatus

WORKLOAD_ATTRIBUTE = "baukit.workload"
REQUEST_TIMEOUT_SECONDS = 10
POLL_SECONDS = 3
TRACE_ID_BYTES = 16
SPAN_ID_BYTES = 8


class CheckFailed(Exception):
    """The trace did not reach Tempo with the expected workload."""


def get(url: str, path: str, headers: dict[str, str] | None = None) -> tuple[int, bytes]:
    target = urllib.parse.urlsplit(url)
    connection = http.client.HTTPConnection(target.netloc, timeout=REQUEST_TIMEOUT_SECONDS)
    try:
        connection.request("GET", path, headers=headers or {})
        response = connection.getresponse()
        return response.status, response.read()
    finally:
        connection.close()


def send_traced_request(echo_url: str, collector_ip: str) -> str:
    trace_id = secrets.token_hex(TRACE_ID_BYTES)
    traceparent = f"00-{trace_id}-{secrets.token_hex(SPAN_ID_BYTES)}-01"
    query = urllib.parse.urlencode({"collector": collector_ip})
    status, body = get(echo_url, f"/traced?{query}", {"traceparent": traceparent})
    if status != HTTPStatus.OK:
        raise CheckFailed(f"GET /traced answered {status}: {body.decode(errors='replace').strip()}")
    return trace_id


def resource_workloads(trace: dict) -> Iterator[object]:
    body = trace.get("trace", trace)
    for resource_spans in body.get("resourceSpans", body.get("batches", [])):
        for attribute in resource_spans.get("resource", {}).get("attributes", []):
            if attribute.get("key") == WORKLOAD_ATTRIBUTE:
                yield next(iter(attribute.get("value", {}).values()), None)


def workload_problem(trace: dict, workload: str) -> str | None:
    """Why the trace does not show the workload yet; None once it does."""
    found = list(resource_workloads(trace))
    if workload in found:
        return None
    if not found:
        return f"no resource carries {WORKLOAD_ATTRIBUTE}"
    return f"{WORKLOAD_ATTRIBUTE} is {found}, not {workload!r}"


def await_workload(tempo_url: str, trace_id: str, workload: str, timeout: float) -> None:
    deadline = time.monotonic() + timeout
    while True:
        status, body = get(tempo_url, f"/api/v2/traces/{trace_id}")
        if status == HTTPStatus.OK:
            problem = workload_problem(json.loads(body), workload)
            if problem is None:
                return
        else:
            problem = f"Tempo answered {status}"
        if time.monotonic() >= deadline:
            raise CheckFailed(f"trace {trace_id} after {timeout:.0f}s: {problem}")
        time.sleep(POLL_SECONDS)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--echo-url", required=True)
    parser.add_argument("--tempo-url", required=True)
    parser.add_argument("--collector-ip", required=True)
    parser.add_argument("--workload", required=True)
    parser.add_argument("--timeout", type=float, default=90)
    args = parser.parse_args(argv)
    try:
        trace_id = send_traced_request(args.echo_url, args.collector_ip)
        await_workload(args.tempo_url, trace_id, args.workload, args.timeout)
    except (CheckFailed, OSError, http.client.HTTPException, json.JSONDecodeError) as error:
        print(f"canary trace check failed: {error}", file=sys.stderr)
        return 1
    print(f"trace {trace_id} reached Tempo with {WORKLOAD_ATTRIBUTE}={args.workload}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
