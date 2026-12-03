"""Drives a generated backend with sync and job traffic until a stop file appears.

Runs in the trace workload Job of tests/postgres-failover and tests/node-drain. Each round creates
an item, which queues an item.created job for the worker, renames or deletes an older one, and pulls
`GET /sync/items` page by page until the device caught up. Requests go one at a time, because the
SyncPull tracer logs a write after its commit. A failed request (the API or its database is gone)
prints a `fail` line and the round starts over; the trace stays valid because the backend logs only
what committed. Each finished round prints `ok <round>`, and the stop file ends the loop with
`stopped`.
"""

from __future__ import annotations

import argparse
import http.client
import json
import sys
import time
import urllib.parse
from dataclasses import dataclass, field
from http import HTTPStatus
from pathlib import Path

REQUEST_TIMEOUT_SECONDS = 5
PAGE_SIZE = 2
MAX_PULLS_PER_ROUND = 200
RENAME_OR_DELETE_CYCLE = 3
RENAME_ROUND = 1
DELETE_ROUND = 2
MIN_ITEMS_TO_DELETE = 3


class RoundFailed(Exception):
    """A request of this round failed; the next round starts over."""


@dataclass
class Device:
    """The pull cursor of one device, reset to revision 0 on resync_required."""

    device_id: str
    revision: int = 0
    last_id: str = ""
    horizon: str = ""
    applied: int = 0

    def query(self, limit: int) -> str:
        params = {
            "afterRevision": str(self.revision),
            "limit": str(limit),
            "deviceId": self.device_id,
        }
        if self.last_id:
            params["afterId"] = self.last_id
        if self.horizon:
            params["horizonRevision"] = self.horizon
        return urllib.parse.urlencode(params)

    def advance(self, page: dict) -> bool:
        self.revision = int(page["nextRevision"])
        self.last_id = str(page.get("nextId") or "")
        self.horizon = str(page.get("horizonRevision") or "")
        self.applied += len(page.get("changes", []))
        return bool(page["more"])

    def reset(self) -> None:
        self.revision, self.last_id, self.horizon = 0, "", ""


@dataclass
class Workload:
    api_url: str
    device: Device
    items: list[str] = field(default_factory=list)

    def call(self, method: str, path: str, body: dict | None = None) -> tuple[int, dict]:
        data = None if body is None else json.dumps(body).encode()
        api = urllib.parse.urlsplit(self.api_url)
        connection = http.client.HTTPConnection(api.netloc, timeout=REQUEST_TIMEOUT_SECONDS)
        try:
            connection.request(method, path, data, {"content-type": "application/json"})
            response = connection.getresponse()
            text = response.read()
            if response.status >= HTTPStatus.MULTIPLE_CHOICES:
                return response.status, {}
            return response.status, json.loads(text) if text else {}
        except (OSError, ValueError, http.client.HTTPException) as error:
            raise RoundFailed(f"{method} {path}: {error!r}") from error
        finally:
            connection.close()

    def expect(self, method: str, path: str, body: dict | None = None) -> dict:
        status, payload = self.call(method, path, body)
        if status >= HTTPStatus.MULTIPLE_CHOICES:
            raise RoundFailed(f"{method} {path}: HTTP {status}")
        return payload

    def catch_up(self) -> None:
        for _ in range(MAX_PULLS_PER_ROUND):
            status, page = self.call("GET", "/sync/items?" + self.device.query(PAGE_SIZE))
            if status == HTTPStatus.CONFLICT:
                self.device.reset()
                continue
            if status >= HTTPStatus.MULTIPLE_CHOICES:
                raise RoundFailed(f"GET /sync/items: HTTP {status}")
            if not self.device.advance(page):
                return
        raise RoundFailed(f"device did not catch up within {MAX_PULLS_PER_ROUND} pulls")

    def round(self, number: int) -> None:
        created = self.expect("POST", "/items", {"name": f"trace round {number}"})
        self.items.append(str(created["id"]))
        step = number % RENAME_OR_DELETE_CYCLE
        if step == RENAME_ROUND and len(self.items) > 1:
            self.expect("PUT", f"/items/{self.items[0]}", {"name": f"renamed in round {number}"})
        if step == DELETE_ROUND and len(self.items) >= MIN_ITEMS_TO_DELETE:
            self.expect("DELETE", f"/items/{self.items.pop(1)}")
        self.catch_up()


def run(workload: Workload, stop_file: Path, pause: float, out=sys.stdout) -> int:
    number = 0
    while not stop_file.exists():
        number += 1
        try:
            workload.round(number)
        except RoundFailed as error:
            print(f"fail {number}: {error}", file=out, flush=True)
        else:
            print(f"ok {number} applied {workload.device.applied}", file=out, flush=True)
        time.sleep(pause)
    print("stopped", file=out, flush=True)
    return number


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--api-url", required=True)
    parser.add_argument("--stop-file", type=Path, required=True)
    parser.add_argument("--device-id", required=True)
    parser.add_argument("--pause", type=float, default=1.0)
    args = parser.parse_args(argv)
    run(Workload(args.api_url.rstrip("/"), Device(args.device_id)), args.stop_file, args.pause)
    return 0


if __name__ == "__main__":
    sys.exit(main())
