"""Checks the tagged triage blocks of runbooks with the format_query API of Prometheus and Loki.

Usage: runbook_queries.py --prometheus HOST:PORT --loki HOST:PORT RUNBOOK_DIR...

A block whose fence reads ```promql triage ...``` or ```logql triage ...``` goes to the matching
server after its placeholders are filled with stand-in values. The script prints one line per
broken block and exits 1 when any block fails to parse.
"""

import argparse
import http.client
import json
import re
import sys
import urllib.parse
from dataclasses import dataclass
from http import HTTPStatus
from pathlib import Path

from step_count import note

STAND_INS = {
    "service": "runbook-check",
    "environment": "testing",
    "namespace": "runbook-check",
    "window": "15m",
}
PLACEHOLDER = re.compile(r"<([a-z_]+)>")
FENCE = re.compile(r"^```(\S*)(.*)$")
FORMAT_PATHS = {"promql": "/api/v1/format_query", "logql": "/loki/api/v1/format_query"}
TIMEOUT_SECONDS = 10


@dataclass(frozen=True)
class Block:
    path: Path
    line: int
    language: str
    body: str


def triage_blocks(path: Path) -> list[Block]:
    blocks = []
    opened = None
    body: list[str] = []
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
        if opened is None:
            fence = FENCE.match(line)
            if fence:
                opened = (number, fence.group(1), "triage" in fence.group(2).split())
                body = []
            continue
        if line.startswith("```"):
            start, language, tagged = opened
            if tagged:
                blocks.append(Block(path, start, language, "\n".join(body)))
            opened = None
            continue
        body.append(line)
    return blocks


def fill(body: str) -> tuple[str, list[str]]:
    unknown = [name for name in PLACEHOLDER.findall(body) if name not in STAND_INS]
    return PLACEHOLDER.sub(
        lambda match: STAND_INS.get(match.group(1), match.group(0)), body
    ), unknown


def format_problem(address: str, language: str, query: str) -> str | None:
    path = FORMAT_PATHS[language] + "?" + urllib.parse.urlencode({"query": query})
    connection = http.client.HTTPConnection(address, timeout=TIMEOUT_SECONDS)
    try:
        connection.request("GET", path)
        response = connection.getresponse()
        raw = response.read()
    finally:
        connection.close()
    if response.status != HTTPStatus.OK:
        return error_text(raw)
    payload = json.loads(raw)
    if payload.get("status") != "success":
        return payload.get("error", "no success status")
    return None


def error_text(raw: bytes) -> str:
    text = raw.decode("utf-8", "replace").strip()
    try:
        return json.loads(text).get("error", text)
    except (json.JSONDecodeError, AttributeError):
        return text


def problems(block: Block, servers: dict[str, str]) -> list[str]:
    server = servers.get(block.language)
    if server is None:
        return []
    query, unknown = fill(block.body)
    if unknown:
        return [f"unknown placeholder <{name}>" for name in unknown]
    problem = format_problem(server, block.language, query)
    return [] if problem is None else [problem]


def markdown_files(directories: list[str]) -> list[Path]:
    return sorted(path for directory in directories for path in Path(directory).rglob("*.md"))


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--prometheus", required=True)
    parser.add_argument("--loki", required=True)
    parser.add_argument("directories", nargs="+")
    args = parser.parse_args(argv)
    servers = {"promql": args.prometheus, "logql": args.loki}
    checked = 0
    failed = 0
    for path in markdown_files(args.directories):
        for block in triage_blocks(path):
            checked += 1
            for problem in problems(block, servers):
                failed += 1
                print(f"{block.path}:{block.line}: {block.language}: {problem}")
    note(f"checked {checked} triage blocks")
    print(f"runbook-queries: {checked} triage blocks, {failed} broken")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
