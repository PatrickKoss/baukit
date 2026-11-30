#!/usr/bin/env python3
"""Write fixtures/trace/generated-v1.json, the trace event schema v1 vectors.

This encoder is independent of the Rust and TypeScript emitters. Each emitter
must turn every valid input into the exact `line` bytes and reject every invalid
input with the named error.
"""

from __future__ import annotations

import json
from pathlib import Path

OUTPUT = Path(__file__).resolve().parent / "generated-v1.json"
I64_MIN = -(2**63)
I64_MAX = 2**63 - 1


def canonical(value: object) -> object:
    if isinstance(value, dict):
        return {key: canonical(value[key]) for key in sorted(value)}
    if isinstance(value, list):
        return [canonical(item) for item in value]
    return value


def encode_line(event: dict) -> str:
    line = {"v": 1, "model": event["model"], "seq": event["seq"], "clock": event["clock"]}
    if "vc" in event:
        line["vc"] = canonical(event["vc"])
    line["node"] = event["node"]
    line["event"] = event["event"]
    line["args"] = canonical(event["args"])
    line["state"] = canonical(event["state"])
    return json.dumps(line, ensure_ascii=False, separators=(",", ":"))


def event(**fields: object) -> dict:
    base = {
        "model": "JobLease",
        "seq": 1,
        "clock": 1,
        "node": "w1/s2",
        "event": "Claim",
        "args": {},
        "state": {},
    }
    base.update(fields)
    return base


VALID = [
    ("minimal", event()),
    (
        "keys_sorted_at_every_depth",
        event(
            args={"job": "j-1", "attempt": 2, "Zeta": True},
            state={"locked_by": "w1", "status": {"z": 1, "a": [{"y": 1, "b": 2}]}},
        ),
    ),
    (
        "nested_values",
        event(
            event="Sweep",
            args={"expired": ["j-1", "j-2"], "empty_list": [], "empty_map": {}},
            state={"rows": [[1, 2], [True, False], [{"k": "v"}]]},
        ),
    ),
    ("integer_extremes", event(args={"max": I64_MAX, "min": I64_MIN, "zero": 0, "neg": -1})),
    (
        "vector_clock",
        event(model="ErasureSaga", seq=7, clock=12, vc={"worker": 3, "api": 9}, event="Ack"),
    ),
    ("vector_clock_empty", event(vc={})),
    (
        "unicode",
        event(node="Köln/𝔘", args={"name": "Grüße 日本 🚀", "rtl": "مرحبا", "ls": "a\u2028b"}),
    ),
    (
        "escaping",
        event(
            args={
                "quote": 'say "hi"',
                "backslash": "C:\\path\\x",
                "slash": "a/b",
                "controls": "\b\f\n\r\t",
                "low": "\u0000\u0001\u001f",
                "del": "\u007f",
            }
        ),
    ),
    ("punctuation_keys", event(args={"a.b": 1, "a-b": 2, "a_b": 3, "A:b": 4, "~": 5, "!": 6})),
    ("large_counters", event(seq=I64_MAX, clock=I64_MAX)),
]

INVALID = [
    ("key_empty", event(args={"": 1}), "invalid_key"),
    ("key_with_space", event(state={"a b": 1}), "invalid_key"),
    ("key_with_quote", event(args={'a"b': 1}), "invalid_key"),
    ("key_with_backslash", event(args={"a\\b": 1}), "invalid_key"),
    ("key_non_ascii", event(args={"grüße": 1}), "invalid_key"),
    ("nested_key_invalid", event(args={"ok": {"bad key": 1}}), "invalid_key"),
    ("vc_key_invalid", event(vc={"w 1": 1}), "invalid_key"),
    ("model_not_identifier", event(model="Job-Lease"), "invalid_name"),
    ("model_empty", event(model=""), "invalid_name"),
    ("event_starts_with_digit", event(event="1Claim"), "invalid_name"),
    ("node_empty", event(node=""), "invalid_name"),
    ("seq_zero", event(seq=0), "out_of_range"),
    ("seq_above_i64", event(seq=I64_MAX + 1), "out_of_range"),
    ("clock_above_i64", event(clock=I64_MAX + 1), "out_of_range"),
    ("vc_above_i64", event(vc={"w1": I64_MAX + 1}), "out_of_range"),
]


def document() -> dict:
    return {
        "schema": 1,
        "description": "Trace event schema v1 vectors, written by fixtures/trace/generate.py.",
        "valid": [{"name": name, "input": data, "line": encode_line(data)} for name, data in VALID],
        "invalid": [{"name": name, "input": data, "error": error} for name, data, error in INVALID],
    }


def main() -> None:
    text = json.dumps(document(), ensure_ascii=False, indent=2)
    OUTPUT.write_text(text + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
