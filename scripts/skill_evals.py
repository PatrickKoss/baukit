"""Replays the recorded eval cases of the triage skills through `baukit observe`.

Usage: skill_evals.py [--baukit PATH] [CASE_DIR...]

Each case is `agent-skills/skills/<skill>/evals/<case>/case.json`: an alert, the recorded
Alertmanager, Prometheus, Loki and Tempo responses, the `baukit observe` steps a person or agent
runs, and the planted root cause. A local HTTP server plays all four services from the recorded
files, so no cluster is needed. A case passes when the output names every `must_name` string,
holds none of the `must_not_name` strings (planted personal data the redaction must remove), and
every recorded response was served at least once.
"""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
import threading
import urllib.parse
from dataclasses import dataclass
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from process_runner import run_process
from step_count import note

ROOT = Path(__file__).resolve().parents[1]
SKILLS = ROOT / "agent-skills" / "skills"
CASE_FILE = "case.json"
CASE_PLACEHOLDER = "{case}"
STEP_TIMEOUT_SECONDS = 60
EMPTY_ANSWERS = {
    "/api/v2/alerts": [],
    "/api/v1/query": {"status": "success", "data": {"resultType": "vector", "result": []}},
    "/loki/api/v1/query_range": {
        "status": "success",
        "data": {"resultType": "streams", "result": []},
    },
}
SERVICE_FLAGS = ("--alertmanager-url", "--prometheus-url", "--loki-url", "--tempo-url")


@dataclass(frozen=True)
class Response:
    path: str
    contains: str
    body: object


@dataclass
class Case:
    directory: Path
    alert: str
    cause: str
    runbooks: list[Path]
    steps: list[list[str]]
    responses: list[Response]
    must_name: list[str]
    must_not_name: list[str]


def load_case(directory: Path) -> Case:
    spec = json.loads((directory / CASE_FILE).read_text(encoding="utf-8"))
    responses = [
        Response(
            path=entry["path"],
            contains=entry.get("contains", ""),
            body=json.loads((directory / entry["file"]).read_text(encoding="utf-8")),
        )
        for entry in spec["responses"]
    ]
    return Case(
        directory=directory,
        alert=spec["alert"],
        cause=spec["cause"],
        runbooks=[resolve(directory, path) for path in spec["runbooks"]],
        steps=[[fill(argument, directory) for argument in step] for step in spec["steps"]],
        responses=responses,
        must_name=spec["must_name"],
        must_not_name=spec.get("must_not_name", []),
    )


def resolve(directory: Path, path: str) -> Path:
    if path.startswith(CASE_PLACEHOLDER):
        return directory / path.removeprefix(CASE_PLACEHOLDER).lstrip("/")
    return ROOT / path


def fill(argument: str, directory: Path) -> str:
    return argument.replace(CASE_PLACEHOLDER, str(directory))


def case_directories(roots: list[Path]) -> list[Path]:
    found = []
    for root in roots:
        if (root / CASE_FILE).is_file():
            found.append(root)
            continue
        found.extend(path.parent for path in root.glob(f"*/evals/*/{CASE_FILE}"))
    return sorted(found)


def pick_response(responses: list[Response], path: str, query: str) -> int | None:
    """Index of the first recorded response for `path` whose `contains` is in `query`."""
    for index, response in enumerate(responses):
        if path == response.path and response.contains in query:
            return index
    return None


class Recorded(ThreadingHTTPServer):
    def __init__(self, responses: list[Response]) -> None:
        super().__init__(("127.0.0.1", 0), Handler)
        self.responses = responses
        self.served: set[int] = set()
        self.lock = threading.Lock()


class Handler(BaseHTTPRequestHandler):
    server: Recorded

    def do_GET(self) -> None:
        url = urllib.parse.urlsplit(self.path)
        parameters = urllib.parse.parse_qs(url.query)
        query = parameters.get("query", [""])[0]
        index = pick_response(self.server.responses, url.path, query)
        if index is not None:
            with self.server.lock:
                self.server.served.add(index)
            self.answer(HTTPStatus.OK, self.server.responses[index].body)
        elif url.path in EMPTY_ANSWERS:
            self.answer(HTTPStatus.OK, EMPTY_ANSWERS[url.path])
        else:
            self.answer(HTTPStatus.NOT_FOUND, {"error": "no recorded response"})

    def answer(self, status: HTTPStatus, body: object) -> None:
        payload = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, format: str, *args: object) -> None:
        return


def describe(response: Response) -> str:
    return f"{response.path} containing {response.contains!r}"


def problems(case: Case, output: str, served: set[int]) -> list[str]:
    found = [f"the report does not name {text!r}" for text in case.must_name if text not in output]
    found.extend(
        f"the report shows planted data {text!r}" for text in case.must_not_name if text in output
    )
    found.extend(
        f"recorded response {describe(response)} was never requested"
        for index, response in enumerate(case.responses)
        if index not in served
    )
    return found


def run_case(case: Case, baukit: Path) -> tuple[str, list[str]]:
    server = Recorded(case.responses)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    base = f"http://127.0.0.1:{server.server_address[1]}"
    output = []
    failures = []
    try:
        with tempfile.TemporaryDirectory() as scratch:
            evidence = Path(scratch) / "evidence.ndjson"
            common = [f"--evidence={evidence}"]
            common += [f"--runbooks={path}" for path in case.runbooks]
            common += [f"{flag}={base}" for flag in SERVICE_FLAGS]
            for step in case.steps:
                command = [str(baukit), "observe", *step, *common]
                result = run_process(
                    command, capture_output=True, text=True, timeout=STEP_TIMEOUT_SECONDS
                )
                output.append(result.stdout + result.stderr)
                if result.returncode != 0:
                    failures.append(f"`baukit observe {' '.join(step)}` exited {result.returncode}")
            if evidence.is_file():
                output.append(evidence.read_text(encoding="utf-8"))
    finally:
        server.shutdown()
        server.server_close()
    text = "\n".join(output)
    return text, failures + problems(case, text, server.served)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--baukit", type=Path, default=ROOT / "cli/target/debug/baukit")
    parser.add_argument("cases", nargs="*", type=Path, default=[SKILLS])
    arguments = parser.parse_args()
    directories = case_directories(arguments.cases)
    if not directories:
        print("no eval cases found", file=sys.stderr)
        return 1
    failed = 0
    for directory in directories:
        case = load_case(directory)
        label = directory.relative_to(ROOT) if directory.is_relative_to(ROOT) else directory
        output, failures = run_case(case, arguments.baukit)
        if failures:
            failed += 1
            print(f"FAIL {label} ({case.alert})")
            for failure in failures:
                print(f"  {failure}")
            print("  output:")
            print("\n".join(f"    {line}" for line in output.splitlines()))
        else:
            print(f"ok   {label} ({case.alert}): {case.cause}")
    note(f"checked {len(directories)} cases")
    print(f"{len(directories) - failed} of {len(directories)} cases name their planted cause")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
