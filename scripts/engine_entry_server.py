#!/usr/bin/env python3
"""Runs a command next to the HTTP server that the app of the engine entry test asks at its start.

An `answering` server answers at once. A `silent` one accepts the request and never answers, so the
app keeps its spinner. With --device, adb forwards the port of that device to the server. Exits with
the status of the command, or with 124 when it ran longer than the limit.
"""

from __future__ import annotations

import argparse
import contextlib
import os
import signal
import subprocess
import sys
import threading
import time
import urllib.parse
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from process_runner import end_now, run_process, running_process, wait_for_end
from stop_signals import end_on_stop_signals

TIMED_OUT = 124
STOP_SECONDS = 10


def handler(silent: bool, stopped: threading.Event) -> type[BaseHTTPRequestHandler]:
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            print(f"app: GET {urllib.parse.unquote(self.path)}", flush=True)
            if silent:
                stopped.wait()
                return
            self.send_response(200)
            self.send_header("Content-Length", "2")
            self.end_headers()
            self.wfile.write(b"ok")

        def log_message(self, *_arguments: object) -> None:
            return

    return Handler


@contextlib.contextmanager
def serving(port: int, silent: bool) -> Iterator[int]:
    stopped = threading.Event()
    server = ThreadingHTTPServer(("127.0.0.1", port), handler(silent, stopped))
    server.daemon_threads = True
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield server.server_address[1]
    finally:
        stopped.set()
        server.shutdown()
        server.server_close()


def terminate(process: subprocess.Popen) -> None:
    with contextlib.suppress(ProcessLookupError):
        os.killpg(process.pid, signal.SIGTERM)
    wait_for_end(process, time.monotonic() + STOP_SECONDS)


def run(command: list[str], limit: float) -> int:
    ends = time.monotonic() + limit
    with running_process(command, terminate, start_new_session=True) as process:
        status = wait_for_end(process, ends)
        if status is None:
            print(f"The flow ran longer than {limit:g} seconds", file=sys.stderr)
            terminate(process)
            end_now(process)
            return TIMED_OUT
    return status if status >= 0 else 128 - status


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("answering", "silent"))
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--device", metavar="SERIAL")
    parser.add_argument("--device-port", type=int, default=0)
    parser.add_argument("--limit", type=float, required=True, metavar="SECONDS")
    parser.add_argument("command", nargs="+")
    arguments = parser.parse_args()
    end_on_stop_signals()
    with serving(arguments.port, arguments.mode == "silent") as port:
        if arguments.device:
            forward = ["reverse", f"tcp:{arguments.device_port}", f"tcp:{port}"]
            run_process(["adb", "-s", arguments.device, *forward], check=True)
        return run(arguments.command, arguments.limit)


if __name__ == "__main__":
    sys.exit(main())
