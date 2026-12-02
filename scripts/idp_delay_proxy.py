#!/usr/bin/env python3
"""HTTP proxy that holds the IdP's answers to refresh-token grants.

Every request goes to the upstream at once. For the first ``--hold-count``
refresh-token grants the proxy reads the upstream's full answer, logs it, and
waits ``--hold`` seconds before passing it on. The log line proves the IdP
answered, so it rotated the token, before the caller saw a byte.
"""

from __future__ import annotations

import argparse
import http.client
import sys
import threading
import time
import urllib.parse
from collections.abc import Callable
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

GRANT_ENDPOINT_SUFFIX = "/protocol/openid-connect/token"
UPSTREAM_TIMEOUT_SECONDS = 30
HOP_HEADERS = frozenset({"connection", "keep-alive", "transfer-encoding", "content-length"})


@dataclass
class HoldPolicy:
    hold_seconds: float
    remaining: int
    sleep: Callable[[float], None] = time.sleep
    _lock: threading.Lock = field(default_factory=threading.Lock)

    def take(self, method: str, path: str, body: bytes) -> bool:
        """True when this request is a refresh grant that still gets held."""
        if method != "POST" or not urllib.parse.urlsplit(path).path.endswith(GRANT_ENDPOINT_SUFFIX):
            return False
        grant = urllib.parse.parse_qs(body.decode("utf-8", "replace")).get("grant_type", [])
        if grant != ["refresh_token"]:
            return False
        with self._lock:
            if self.remaining <= 0:
                return False
            self.remaining -= 1
            return True


def make_handler(
    upstream: urllib.parse.SplitResult, policy: HoldPolicy
) -> type[BaseHTTPRequestHandler]:
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def _forward(self) -> None:
            length = int(self.headers.get("Content-Length") or 0)
            body = self.rfile.read(length) if length else b""
            held = policy.take(self.command, self.path, body)
            connection = http.client.HTTPConnection(
                upstream.hostname or "", upstream.port or 80, timeout=UPSTREAM_TIMEOUT_SECONDS
            )
            headers = {k: v for k, v in self.headers.items() if k.lower() not in HOP_HEADERS}
            connection.request(self.command, self.path, body=body or None, headers=headers)
            response = connection.getresponse()
            payload = response.read()
            connection.close()
            if held:
                log(f"upstream answered {response.status} to a refresh grant")
                log(f"holding it {policy.hold_seconds}s")
                policy.sleep(policy.hold_seconds)
                log("releasing the held refresh answer")
            self.send_response(response.status)
            for key, value in response.getheaders():
                if key.lower() not in HOP_HEADERS:
                    self.send_header(key, value)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        do_GET = do_POST = do_PUT = do_DELETE = _forward

        def log_message(self, format: str, *args: object) -> None:
            log(format % args)

    return Handler


def log(message: str) -> None:
    print(f"idp-delay: {message}", file=sys.stderr, flush=True)


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--listen", default="0.0.0.0:8080")
    parser.add_argument("--upstream", required=True)
    parser.add_argument("--hold", type=float, required=True)
    parser.add_argument("--hold-count", type=int, default=1)
    args = parser.parse_args(argv)
    host, _, port = args.listen.rpartition(":")
    policy = HoldPolicy(hold_seconds=args.hold, remaining=args.hold_count)
    server = ThreadingHTTPServer(
        (host, int(port)), make_handler(urllib.parse.urlsplit(args.upstream), policy)
    )
    log(f"listening on {args.listen}, upstream {args.upstream}")
    server.serve_forever()


if __name__ == "__main__":
    main()
