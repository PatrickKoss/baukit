import contextlib
import importlib.util
import io
import json
import os
import re
import stat
import sys
import tempfile
import unittest
from pathlib import Path

E2E = Path(__file__).resolve().parent
_SPEC = importlib.util.spec_from_file_location("continuity", E2E / "continuity.py")
assert _SPEC is not None and _SPEC.loader is not None
continuity = importlib.util.module_from_spec(_SPEC)
sys.modules["continuity"] = continuity
_SPEC.loader.exec_module(continuity)

SCHEMA = Path(__file__).resolve().parents[3] / "fixtures" / "continuity" / "result-v1.schema.json"
OUTAGE = 1_767_225_600.0


def measurement(**overrides: float) -> continuity.Measurement:
    values: dict = {
        "suite": "postgres-failover",
        "cluster": "baukit-platform-e2e",
        "outage_start": OUTAGE,
        "recovered_at": OUTAGE + 42.5,
        "last_acknowledged_write": OUTAGE - 0.4,
        "last_recovered_write": OUTAGE - 0.4,
        "rto_target_seconds": 240.0,
        "rpo_target_seconds": 0.0,
    }
    values.update(overrides)
    return continuity.Measurement(**values)


def run(*argv: str) -> tuple[int, str, str]:
    stdout, stderr = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
        code = continuity.main(list(argv))
    return code, stdout.getvalue(), stderr.getvalue()


class ClientLogTest(unittest.TestCase):
    LOG = [
        "12:00:00 ok 1 1767225598.100",
        "12:00:01 ok 2 1767225599.600",
        "12:00:02 fail: connection refused",
        "12:00:04 fail: the database system is starting up",
        "12:00:44 ok 3 1767225642.500",
        "12:00:45 ok 4 1767225643.500",
    ]

    def test_finds_the_writes_around_the_outage(self) -> None:
        before, after = continuity.around_outage(continuity.acknowledged_writes(self.LOG), OUTAGE)
        self.assertEqual((before.row_id, before.epoch), (2, 1767225599.6))
        self.assertEqual(after.epoch, 1767225642.5)

    def test_failed_lines_are_not_writes(self) -> None:
        writes = continuity.acknowledged_writes(self.LOG)
        self.assertEqual([write.row_id for write in writes], [1, 2, 3, 4])

    def test_a_client_that_never_wrote_after_the_outage_is_an_error(self) -> None:
        with self.assertRaisesRegex(ValueError, "no write after"):
            continuity.around_outage(continuity.acknowledged_writes(self.LOG[:4]), OUTAGE)

    def test_a_client_that_never_wrote_before_the_outage_is_an_error(self) -> None:
        with self.assertRaisesRegex(ValueError, "no write before"):
            continuity.around_outage(continuity.acknowledged_writes(self.LOG[4:]), OUTAGE)

    def test_the_command_prints_id_and_times(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "client.log"
            log.write_text("\n".join(self.LOG) + "\n", encoding="utf-8")
            code, out, _ = run("client-log", "--log", str(log), "--outage-start", str(OUTAGE))
        self.assertEqual(code, 0)
        self.assertEqual(out.split(), ["2", "1767225599.6", "1767225642.5"])


class RecordTest(unittest.TestCase):
    def test_a_recovery_within_both_targets_passes(self) -> None:
        record = continuity.build_record(measurement())
        self.assertTrue(record["passed"])
        self.assertEqual(
            record["rto"], {"target_seconds": 240.0, "achieved_seconds": 42.5, "met": True}
        )
        self.assertEqual(
            record["rpo"], {"target_seconds": 0.0, "achieved_seconds": 0.0, "met": True}
        )

    def test_a_slow_recovery_fails_the_rto(self) -> None:
        record = continuity.build_record(measurement(recovered_at=OUTAGE + 300))
        self.assertFalse(record["passed"])
        self.assertFalse(record["rto"]["met"])
        self.assertTrue(record["rpo"]["met"])

    def test_a_lost_acknowledged_write_fails_a_zero_rpo(self) -> None:
        record = continuity.build_record(measurement(last_recovered_write=OUTAGE - 1.4))
        self.assertFalse(record["passed"])
        self.assertEqual(record["rpo"]["achieved_seconds"], 1.0)
        self.assertFalse(record["rpo"]["met"])

    def test_impossible_measurements_are_errors(self) -> None:
        with self.assertRaisesRegex(ValueError, "before the outage"):
            continuity.build_record(measurement(recovered_at=OUTAGE - 1))
        with self.assertRaisesRegex(ValueError, "newer than"):
            continuity.build_record(measurement(last_recovered_write=OUTAGE))

    def test_times_are_utc_with_milliseconds(self) -> None:
        record = continuity.build_record(measurement())
        self.assertEqual(record["outage_started_at"], "2026-01-01T00:00:00.000Z")
        self.assertEqual(record["last_acknowledged_write_at"], "2025-12-31T23:59:59.600Z")

    def test_the_record_matches_the_schema(self) -> None:
        schema = json.loads(SCHEMA.read_text(encoding="utf-8"))
        record = continuity.build_record(measurement())
        self.assertEqual(sorted(record), sorted(schema["required"]))
        self.assertEqual(sorted(record), sorted(schema["properties"]))
        self.assertEqual(record["schema"], schema["properties"]["schema"]["const"])
        time = re.compile(schema["$defs"]["time"]["pattern"])
        for key, spec in schema["properties"].items():
            if spec.get("$ref") == "#/$defs/time":
                self.assertRegex(record[key], time)
        objective = schema["$defs"]["objective"]
        for key in ("rto", "rpo"):
            self.assertEqual(sorted(record[key]), sorted(objective["required"]))

    def test_the_command_writes_the_record_and_exits_1_on_a_miss(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / "continuity" / "backup-restore.json"
            args = [
                "record",
                "--suite",
                "backup-restore",
                "--cluster",
                "e2e",
                "--out",
                str(out),
                "--outage-start",
                str(OUTAGE),
                "--recovered-at",
                str(OUTAGE + 600),
                "--last-acknowledged-write",
                str(OUTAGE - 10),
                "--last-recovered-write",
                str(OUTAGE - 70),
                "--rto-target-seconds",
                "1800",
            ]
            code, stdout, _ = run(*args, "--rpo-target-seconds", "900")
            self.assertEqual(code, 0, stdout)
            self.assertEqual(
                json.loads(out.read_text(encoding="utf-8"))["rpo"]["achieved_seconds"], 60.0
            )
            code, stdout, _ = run(*args, "--rpo-target-seconds", "30")
            self.assertEqual(code, continuity.EXCEEDED_EXIT)
            self.assertIn("backup-restore RPO 60.0s, target 30.0s: EXCEEDED", stdout)
            self.assertFalse(json.loads(out.read_text(encoding="utf-8"))["passed"])

    def test_an_impossible_measurement_exits_2(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            code, _, stderr = run(
                "record",
                "--suite",
                "s",
                "--cluster",
                "c",
                "--out",
                str(Path(directory) / "r.json"),
                "--outage-start",
                "10",
                "--recovered-at",
                "5",
                "--last-acknowledged-write",
                "1",
                "--last-recovered-write",
                "1",
                "--rto-target-seconds",
                "1",
                "--rpo-target-seconds",
                "1",
            )
        self.assertEqual(code, 2)
        self.assertIn("before the outage", stderr)


FAKE_COSIGN = """#!/bin/sh
set -eu
printf '%s\\n' "$*" >> "$(dirname "$0")/calls"
case " $* " in *" --key bad "*) echo "key refused" >&2; exit 1 ;; esac
while [ "$#" -gt 1 ]; do
  if [ "$1" = --bundle ]; then bundle=$2; fi
  shift
done
sha256sum "$1" > "$bundle"
"""


class SignTest(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        root = Path(self.directory.name)
        self.cosign = root / "cosign"
        self.cosign.write_text(FAKE_COSIGN)
        os.chmod(self.cosign, stat.S_IRWXU)
        self.records = root / "continuity"
        self.records.mkdir()
        (self.records / "backup-restore.json").write_text("{}\n")
        (self.records / "restore-test-cronjob.json").write_text("{}\n")

    def tearDown(self) -> None:
        self.directory.cleanup()

    def sign(self, key: str = "env://KEY", *extra: str) -> tuple[int, str, str]:
        return run(
            "sign", "--dir", str(self.records), "--key", key, "--cosign", str(self.cosign), *extra
        )

    def test_each_record_gets_a_bundle_next_to_it(self) -> None:
        code, stdout, _ = self.sign("env://KEY", "--signing-config", "config.json")
        self.assertEqual(code, 0)
        for name in ("backup-restore.json", "restore-test-cronjob.json"):
            self.assertTrue((self.records / f"{name}.sigstore.json").is_file())
            self.assertIn(name, stdout)
        calls = (self.records.parent / "calls").read_text().splitlines()
        self.assertEqual(len(calls), 2)
        self.assertTrue(
            calls[0].startswith("sign-blob --yes --key env://KEY --signing-config config.json")
        )

    def test_signed_records_and_bundles_are_not_signed_again(self) -> None:
        self.assertEqual(self.sign()[0], 0)
        self.assertEqual(self.sign()[0], 0)
        calls = (self.records.parent / "calls").read_text().splitlines()
        self.assertEqual(len(calls), 2)

    def test_a_refused_signature_exits_2_and_names_the_record(self) -> None:
        code, _, stderr = self.sign("bad")
        self.assertEqual(code, 2)
        self.assertIn("backup-restore.json failed: key refused", stderr)


if __name__ == "__main__":
    unittest.main()
