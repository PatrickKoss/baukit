from __future__ import annotations

import importlib.util
import json
import re
import sys
import tempfile
import unittest
from pathlib import Path
from subprocess import CompletedProcess

from process_runner import run_process

SCRIPT = Path(__file__).with_name("trace_to_tla.py")
VECTORS = Path(__file__).resolve().parents[1] / "fixtures" / "trace" / "generated-v1.json"
SPEC = importlib.util.spec_from_file_location("trace_to_tla", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
trace_to_tla = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(trace_to_tla)

TLA_UNESCAPES = {'"': '"', "\\": "\\", "t": "\t", "n": "\n", "r": "\r", "f": "\f"}
TLA_LITERAL = re.compile(r'"((?:[^"\\]|\\.)*)"')
LINE = (
    '{"v":1,"model":"JobLease","seq":1,"clock":1,"node":"w1","event":"Claim","args":%s,"state":{}}'
)


def vectors() -> dict[str, list[dict[str, object]]]:
    return json.loads(VECTORS.read_text(encoding="utf-8"))


def line_from_input(record: dict[str, object]) -> str:
    return json.dumps({"v": 1, **record}, ensure_ascii=False, separators=(",", ":"))


def read_tla_literal(body: str) -> str:
    """Decode a TLA+ string literal body the way TLC reads it, then back to the trace string."""
    value = re.sub(r"\\(.)", lambda match: TLA_UNESCAPES[match.group(1)], body)
    return json.JSONDecoder(strict=False).decode('"' + value.replace('"', '\\"') + '"')


class ConvertTest(unittest.TestCase):
    def test_every_valid_vector_converts(self) -> None:
        for vector in vectors()["valid"]:
            with self.subTest(vector=vector["name"]):
                module = trace_to_tla.convert([str(vector["line"])])
                self.assertTrue(module.startswith("---- MODULE TraceData ----\n"))
                self.assertIn(f'"event" :> "{vector["input"]["event"]}"', module)
                module.encode("ascii")

    def test_every_invalid_vector_fails(self) -> None:
        for vector in vectors()["invalid"]:
            with self.subTest(vector=vector["name"]), self.assertRaises(ValueError):
                trace_to_tla.convert([line_from_input(vector["input"])])

    def test_rejects_null_float_version_and_shape(self) -> None:
        cases = {
            "null": LINE % '{"a":null}',
            "float": LINE % '{"a":1.5}',
            "exponent": LINE % '{"a":1e3}',
            "nan": LINE % '{"a":NaN}',
            "version 2": LINE.replace('"v":1', '"v":2') % "{}",
            "version true": LINE.replace('"v":1', '"v":true') % "{}",
            "missing state": LINE.replace(',"state":{}', "") % "{}",
            "unknown key": LINE.replace('"state":{}', '"state":{},"x":1') % "{}",
            "duplicate key": LINE % '{"a":1,"a":2}',
            "array line": "[1]",
            "not json": "{",
        }
        for name, text in cases.items():
            with self.subTest(case=name), self.assertRaises(ValueError):
                trace_to_tla.convert([text])

    def test_error_names_the_line(self) -> None:
        with self.assertRaisesRegex(ValueError, r"^line 2: null is not allowed"):
            trace_to_tla.convert([LINE % "{}", LINE % '{"a":null}'])
        with self.assertRaisesRegex(ValueError, r"^line 1: empty line"):
            trace_to_tla.convert(["", LINE % "{}"])

    def test_strings_round_trip(self) -> None:
        samples = [
            'say "hi"',
            "C:\\path\\x",
            "\\u00e9 is not an escape",
            "\b\f\n\r\t\x00\x01\x1f\x7f",
            "Grüße 日本 🚀 مرحبا",
            "a/b",
        ]
        for sample in samples:
            with self.subTest(sample=sample):
                literal = trace_to_tla.tla_string(sample)
                literal.encode("ascii")
                match = TLA_LITERAL.fullmatch(literal)
                self.assertIsNotNone(match)
                self.assertEqual(read_tla_literal(match.group(1)), sample)

    def test_distinct_strings_stay_distinct(self) -> None:
        self.assertNotEqual(trace_to_tla.tla_string("é"), trace_to_tla.tla_string("\\u00e9"))

    def test_values(self) -> None:
        module = trace_to_tla.convert([LINE % '{"a-b":[true,-1,{}],"n":[]}'])
        self.assertIn(
            '"args" :> ("a-b" :> <<TRUE, -1, [k \\in {} |-> ""]>> @@ "n" :> <<>>)', module
        )


class CliTest(unittest.TestCase):
    def run_cli(self, text: str, out: Path) -> CompletedProcess[str]:
        trace = out / "t.ndjson"
        trace.write_text(text, encoding="utf-8")
        return run_process(
            [sys.executable, "-I", str(SCRIPT), str(trace), str(out / "gen"), "Data"],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_writes_module(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_cli(LINE % "{}" + "\n", Path(tmp))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("MODULE Data", (Path(tmp) / "gen" / "Data.tla").read_text())

    def test_reports_bad_input(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_cli(LINE % '{"a":0.5}\n', Path(tmp))
            self.assertEqual(result.returncode, 1)
            self.assertIn("line 1: not a valid trace line", result.stderr)
            self.assertFalse((Path(tmp) / "gen").exists())


class ProjectTest(unittest.TestCase):
    LINES = [
        LINE % '{"job":"a","attempt":1}',
        LINE % '{"job":"b"}',
        LINE % '{"attempt":2,"job":"a"}',
        LINE % "{}",
    ]

    def test_groups_lines_by_key_and_drops_it(self) -> None:
        parts = trace_to_tla.project(self.LINES, "job")
        self.assertEqual([[number for number, _ in part] for part in parts], [[1, 3], [2], [4]])
        first = [json.loads(text)["args"] for _, text in parts[0]]
        self.assertEqual(first, [{"attempt": 1}, {"attempt": 2}])

    def test_a_view_key_shares_lines_without_it(self) -> None:
        lines = [
            LINE % '{"owner":"o","row":1}',
            LINE % '{"owner":"o","client":"phone"}',
            LINE % '{"owner":"o","client":"laptop"}',
            LINE % '{"owner":"o","row":2}',
            LINE % '{"owner":"p","row":3}',
        ]
        parts = trace_to_tla.project(lines, "owner", "client")
        self.assertEqual(
            [[number for number, _ in part] for part in parts], [[1, 2, 4], [1, 3, 4], [5]]
        )
        self.assertEqual(json.loads(parts[1][1][1])["args"], {})

    def test_rejects_a_structured_view(self) -> None:
        with self.assertRaisesRegex(ValueError, "line 1: args.client must be a scalar"):
            trace_to_tla.project([LINE % '{"owner":"o","client":{}}'], "owner", "client")

    def test_rejects_a_structured_key(self) -> None:
        with self.assertRaisesRegex(ValueError, "line 1: args.job must be a scalar"):
            trace_to_tla.project([LINE % '{"job":[1]}'], "job")

    def test_cli_writes_parts_and_line_maps(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            trace = Path(tmp) / "t.ndjson"
            trace.write_text("\n".join(self.LINES) + "\n", encoding="utf-8")
            command = [sys.executable, "-I", str(SCRIPT), "--project", "job", str(trace)]
            result = run_process(
                [*command, str(Path(tmp) / "parts")], capture_output=True, text=True, check=False
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((Path(tmp) / "parts" / "part-1.lines").read_text(), "1\n3\n")
            part = (Path(tmp) / "parts" / "part-3.ndjson").read_text()
            self.assertEqual(len(part.splitlines()), 1)


if __name__ == "__main__":
    unittest.main()
