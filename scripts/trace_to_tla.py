"""Turn an NDJSON trace (schema v1, fixtures/trace/README.md) into a TLA+ module.

The module defines TraceLog, the trace as a tuple of records. Objects become
functions from key strings to values, built with :> and @@ so keys that are not
TLA+ identifiers still work; r.key and r["key"] read them alike.

TLA+ string literals hold printable ASCII plus tab, newline, return and form
feed. Every other character is written as \\uXXXX (UTF-16, like JSON), so the
backslash itself becomes \\\\ in the model value to keep the mapping one to one.

With --project KEY the trace is split instead: the lines sharing args[KEY]
go to OUT_DIR/part-<n>.ndjson in order, with KEY removed, and
OUT_DIR/part-<n>.lines lists the original line number of each. Lines without
KEY form one part of their own. With --project "KEY VIEW" each of those parts
is split again by args[VIEW]: a line without VIEW goes into every view part of
its entity, and VIEW is removed too.

Usage: python3 -I scripts/trace_to_tla.py TRACE.ndjson OUT_DIR [MODULE]
       python3 -I scripts/trace_to_tla.py --project "KEY [VIEW]" TRACE.ndjson OUT_DIR
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

SCHEMA_VERSION = 1
REQUIRED_KEYS = ("v", "model", "seq", "clock", "node", "event", "args", "state")
OPTIONAL_KEYS = ("vc",)
NAME = re.compile(r"^[A-Za-z][A-Za-z0-9_]*$")
DEFAULT_MODULE = "TraceData"
TLA_ESCAPES = {'"': '\\"', "\\": "\\\\", "\t": "\\t", "\n": "\\n", "\r": "\\r", "\f": "\\f"}
PRINTABLE = range(0x20, 0x7F)
BMP_LIMIT = 0x10000
I64_MIN = -(2**63)
I64_MAX = 2**63 - 1
KEY_CHARS = re.compile(r"^[!#-\[\]-~]+$")


class TraceError(ValueError):
    """A trace line that the converter refuses, with its 1-based line number."""

    def __init__(self, line: int, message: str) -> None:
        super().__init__(f"line {line}: {message}")


def model_string(text: str) -> str:
    """The string value the model sees for a trace string."""
    out = []
    for char in text:
        code = ord(char)
        if char == "\\":
            out.append("\\\\")
        elif code in PRINTABLE or char in "\t\n\r\f":
            out.append(char)
        elif code < BMP_LIMIT:
            out.append(f"\\u{code:04x}")
        else:
            high, low = divmod(code - BMP_LIMIT, 0x400)
            out.append(f"\\u{0xD800 + high:04x}\\u{0xDC00 + low:04x}")
    return "".join(out)


def tla_string(text: str) -> str:
    value = model_string(text)
    return '"' + "".join(TLA_ESCAPES.get(char, char) for char in value) + '"'


def tla_value(value: object, line: int) -> str:
    if isinstance(value, bool):
        return "TRUE" if value else "FALSE"
    if isinstance(value, int):
        if not I64_MIN <= value <= I64_MAX:
            raise TraceError(line, f"integer {value} does not fit in 64 bits")
        return str(value)
    if isinstance(value, str):
        return tla_string(value)
    if isinstance(value, list):
        return "<<" + ", ".join(tla_value(item, line) for item in value) + ">>"
    if isinstance(value, dict):
        return tla_record(value, line)
    if value is None:
        raise TraceError(line, "null is not allowed; leave the key out")
    raise TraceError(line, f"{type(value).__name__} values are not allowed")


def tla_record(record: dict[str, object], line: int) -> str:
    if not record:
        return '[k \\in {} |-> ""]'
    bad = [key for key in record if not KEY_CHARS.match(key)]
    if bad:
        rule = "printable ASCII without space, quote or backslash"
        raise TraceError(line, f"invalid keys {bad}: use {rule}")
    pairs = (f"{tla_string(key)} :> {tla_value(item, line)}" for key, item in record.items())
    return "(" + " @@ ".join(pairs) + ")"


def reject_float(text: str) -> float:
    raise ValueError(f"number {text} is not an integer")


def unique_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    record = dict(pairs)
    if len(record) != len(pairs):
        raise ValueError("duplicate key")
    return record


def parse_line(text: str, line: int) -> dict[str, object]:
    try:
        record = json.loads(
            text,
            parse_float=reject_float,
            parse_constant=reject_float,
            object_pairs_hook=unique_keys,
        )
    except ValueError as error:
        raise TraceError(line, f"not a valid trace line: {error}") from error
    if not isinstance(record, dict):
        raise TraceError(line, "a trace line is a JSON object")
    check_schema(record, line)
    return record


def check_schema(record: dict[str, object], line: int) -> None:
    version = record.get("v")
    if type(version) is not int or version != SCHEMA_VERSION:
        raise TraceError(line, f"unknown schema version {version!r}, expected {SCHEMA_VERSION}")
    missing = [key for key in REQUIRED_KEYS if key not in record]
    if missing:
        raise TraceError(line, f"missing keys {missing}")
    unknown = sorted(set(record) - set(REQUIRED_KEYS) - set(OPTIONAL_KEYS))
    if unknown:
        raise TraceError(line, f"unknown keys {unknown}")
    for key in ("model", "event"):
        if not isinstance(record[key], str) or not NAME.match(record[key]):
            raise TraceError(line, f"{key} must match {NAME.pattern}")
    if not isinstance(record["node"], str) or not record["node"]:
        raise TraceError(line, "node must be a non-empty string")
    for key, minimum in (("seq", 1), ("clock", 0)):
        if type(record[key]) is not int or record[key] < minimum:
            raise TraceError(line, f"{key} must be an integer of at least {minimum}")
    for key in ("args", "state", "vc"):
        if key in record and not isinstance(record[key], dict):
            raise TraceError(line, f"{key} must be an object")
    for node, clock in dict(record.get("vc", {})).items():
        if type(clock) is not int:
            raise TraceError(line, f"vc entry {node!r} must be an integer")


def convert(lines: list[str], module: str = DEFAULT_MODULE) -> str:
    if not NAME.match(module):
        raise ValueError(f"module name must match {NAME.pattern}")
    records = []
    for number, text in enumerate(lines, start=1):
        if not text.strip():
            raise TraceError(number, "empty line")
        records.append(f"    \\* line {number}\n    {tla_value(parse_line(text, number), number)}")
    if not records:
        raise ValueError("the trace has no lines")
    body = ",\n".join(records)
    return (
        f"---- MODULE {module} ----\n"
        "\\* Generated by scripts/trace_to_tla.py. Do not edit.\n"
        "EXTENDS Integers, TLC\n"
        f"TraceLog == <<\n{body}\n>>\n"
        "====\n"
    )


def project(lines: list[str], key: str, view: str | None = None) -> list[list[tuple[int, str]]]:
    """Each value of args[key] with its lines, in order of first appearance.

    With a view key, each entity's lines split again by args[view]; lines
    without it are shared by every view of the entity.
    """
    entities: dict[object, list[tuple[int, object, str]]] = {}
    for number, text in enumerate(lines, start=1):
        if not text.strip():
            raise TraceError(number, "empty line")
        record = parse_line(text, number)
        args = record["args"]
        if not isinstance(args, dict):
            raise TraceError(number, "args must be an object")
        value = args.pop(key, None)
        seen = args.pop(view, None) if view is not None else None
        for name, scalar in ((key, value), (view, seen)):
            if isinstance(scalar, (dict, list)):
                raise TraceError(number, f"args.{name} must be a scalar")
        entities.setdefault(value, []).append(
            (number, seen, json.dumps(record, separators=(",", ":")))
        )
    if not entities:
        raise ValueError("the trace has no lines")
    parts: list[list[tuple[int, str]]] = []
    for entity in entities.values():
        views = list(dict.fromkeys(seen for _, seen, _ in entity if seen is not None))
        if not views:
            parts.append([(number, text) for number, _, text in entity])
            continue
        for name in views:
            parts.append([(number, text) for number, seen, text in entity if seen in (None, name)])
    return parts


def write_parts(parts: list[list[tuple[int, str]]], out_dir: Path) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)
    for index, part in enumerate(parts, start=1):
        lines = "".join(f"{text}\n" for _, text in part)
        numbers = "".join(f"{number}\n" for number, _ in part)
        (out_dir / f"part-{index}.ndjson").write_text(lines, encoding="utf-8")
        (out_dir / f"part-{index}.lines").write_text(numbers, encoding="ascii")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--project", metavar="KEY [VIEW]")
    parser.add_argument("trace", type=Path)
    parser.add_argument("out_dir", type=Path)
    parser.add_argument("module", nargs="?", default=DEFAULT_MODULE)
    args = parser.parse_args(argv)
    if args.project is not None:
        try:
            key, *view = args.project.split()
            text = args.trace.read_text(encoding="utf-8").splitlines()
            parts = project(text, key, view[0] if view else None)
        except (OSError, UnicodeDecodeError, ValueError) as error:
            print(f"{args.trace}: {error}", file=sys.stderr)
            return 1
        write_parts(parts, args.out_dir)
        return 0
    try:
        text = convert(args.trace.read_text(encoding="utf-8").splitlines(), args.module)
    except (OSError, UnicodeDecodeError, ValueError) as error:
        print(f"{args.trace}: {error}", file=sys.stderr)
        return 1
    args.out_dir.mkdir(parents=True, exist_ok=True)
    (args.out_dir / f"{args.module}.tla").write_text(text, encoding="ascii")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
