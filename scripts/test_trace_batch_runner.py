import hashlib
import os
import shutil
import signal
import subprocess
import tempfile
import time
import tomllib
import unittest
from pathlib import Path

import trace_to_tla
from process_runner import run_process, start_process

ROOT = Path(__file__).resolve().parents[1]
MODELS = ROOT / "models"
RUNNER_SRC = MODELS / "tools/TraceBatchRunner.java"
TRACE_CHECK = MODELS / "trace-check.sh"
CHECK_SCRIPT = MODELS / "check.sh"
JAVA_BIN = shutil.which("java")
JAVAC_BIN = shutil.which("javac")


def pinned_tla2tools_digests() -> set[str]:
    tools = tomllib.loads((ROOT / "deploy/tools.toml").read_text(encoding="utf-8"))["tools"]
    return set(tools["tla2tools"]["sha256"].values())


def find_tla2tools_jar() -> Path | None:
    if env_jar := os.environ.get("TLA2TOOLS_JAR"):
        return Path(env_jar).resolve()
    candidates = [ROOT / ".tools/bin/tla2tools"]
    if tools_dir := os.environ.get("BAUKIT_TOOLS_DIR"):
        candidates.append(Path(tools_dir) / "bin/tla2tools")
    cache_root = Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache"))
    candidates.append(cache_root / "baukit/tools/bin/tla2tools")
    digests = pinned_tla2tools_digests()
    for candidate in candidates:
        if candidate.is_file() and hashlib.sha256(candidate.read_bytes()).hexdigest() in digests:
            return candidate.resolve()
    return None


TLA2TOOLS_JAR = find_tla2tools_jar()

FAKE_CHECK_JAVA = """#!/bin/sh
cfg=""
prev=""
for arg in "$@"; do
  if [ "$prev" = -config ]; then
    cfg=$arg
    prev=""
    continue
  fi
  [ "$arg" = -config ] && prev=-config
done
printf '%s\\n' "$cfg" >> "$FAKE_LOG"
echo "Model checking completed. No error has been found."
echo "10 states generated, 5 distinct states found, 0 states left on queue."
echo "Finished in 00s at (2026-01-01 00:00:00)"
exit 0
"""

JSON_PROBE_JAVA = """package tlc2.module;

import tlc2.value.impl.StringValue;
import tlc2.value.impl.Value;

public final class TestJsonProbe {
    private TestJsonProbe() {}

    public static Value GetJsonProp() {
        return new StringValue(System.getProperty("JSON", "<unset>"));
    }
}
"""

JSON_PROBE_TLA = """---- MODULE TestJsonProbe ----
GetJsonProp == "<override>"
====
"""


def descendant_pids(root_pid: int) -> set[int]:
    children: dict[int, list[int]] = {}
    proc_root = Path("/proc")
    if not proc_root.is_dir():
        return set()
    for entry in proc_root.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            stat = (entry / "stat").read_text(encoding="utf-8")
            after_comm = stat.rsplit(")", 1)[1].split()
            ppid = int(after_comm[1])
        except (OSError, IndexError, ValueError):
            continue
        children.setdefault(ppid, []).append(int(entry.name))
    found: set[int] = set()
    stack = list(children.get(root_pid, ()))
    while stack:
        pid = stack.pop()
        if pid in found:
            continue
        found.add(pid)
        stack.extend(children.get(pid, ()))
    return found


def pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    stat_path = Path(f"/proc/{pid}/stat")
    if stat_path.is_file():
        try:
            state = stat_path.read_text(encoding="utf-8").rsplit(")", 1)[1].split()[0]
            if state == "Z":
                return False
        except (OSError, IndexError):
            return False
    return True


class TraceBatchRunnerUnitTests(unittest.TestCase):
    def test_check_sh_ignores_tools_directory(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            models_dir = root / "models"
            models_dir.mkdir()
            shutil.copy(CHECK_SCRIPT, models_dir / "check.sh")
            (models_dir / "tools").mkdir()
            shutil.copy(RUNNER_SRC, models_dir / "tools/TraceBatchRunner.java")
            alpha = models_dir / "Alpha"
            alpha.mkdir()
            (alpha / "Alpha.tla").write_text("---- MODULE Alpha ----\n====\n", encoding="utf-8")
            (alpha / "Alpha.cfg").write_text("SPECIFICATION Spec\n", encoding="utf-8")
            bin_dir = root / "bin"
            bin_dir.mkdir()
            fake_java = bin_dir / "java"
            fake_java.write_text(FAKE_CHECK_JAVA, encoding="utf-8")
            fake_java.chmod(0o755)
            jar = root / "tla2tools"
            jar.write_text("", encoding="utf-8")
            log_file = root / "calls.log"
            env = {
                "PATH": f"{bin_dir}:/usr/bin:/bin",
                "TLA2TOOLS_JAR": str(jar),
                "FAKE_LOG": str(log_file),
                "TLC_WORKERS": "1",
            }
            result = run_process(
                ["sh", str(models_dir / "check.sh")],
                capture_output=True,
                text=True,
                env=env,
                timeout=30,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertNotIn("tools", result.stdout)
            self.assertEqual(log_file.read_text(encoding="utf-8").splitlines(), ["Alpha.cfg"])

    def test_trace_check_validates_positive_integer_env_vars(self) -> None:
        for var, bad_value in (("TRACE_CHECK_JOBS", "0"), ("TRACE_CHECK_TIMEOUT", "abc")):
            env = os.environ.copy()
            env[var] = bad_value
            result = run_process(
                ["sh", str(TRACE_CHECK)],
                capture_output=True,
                text=True,
                env=env,
                timeout=15,
            )
            self.assertEqual(result.returncode, 2)
            self.assertIn(var, result.stderr)


@unittest.skipUnless(
    TLA2TOOLS_JAR is not None and JAVA_BIN is not None and JAVAC_BIN is not None,
    "requires java, javac, and the tla2tools.jar pinned in deploy/tools.toml",
)
class TraceBatchRunnerRealTlcTests(unittest.TestCase):
    _classes_tmp: tempfile.TemporaryDirectory[str]
    _classes_dir: Path

    @classmethod
    def setUpClass(cls) -> None:
        assert TLA2TOOLS_JAR is not None
        cls._classes_tmp = tempfile.TemporaryDirectory(prefix="tbr-test-classes-")
        cls._classes_dir = Path(cls._classes_tmp.name)
        run_process(
            [
                "javac",
                "-cp",
                str(TLA2TOOLS_JAR),
                "-d",
                str(cls._classes_dir),
                str(RUNNER_SRC),
            ],
            check=True,
            capture_output=True,
            text=True,
            timeout=60,
        )

    @classmethod
    def tearDownClass(cls) -> None:
        cls._classes_tmp.cleanup()

    def _prepare_trace_job(
        self,
        work_root: Path,
        job_id: str,
        spec_dir: Path,
        trace_path: Path,
        *,
        json_prop: str = "",
    ) -> tuple[str, Path, Path]:
        job_dir = work_root / job_id
        gen_dir = job_dir / "generated"
        gen_dir.mkdir(parents=True, exist_ok=True)
        lines = trace_path.read_text(encoding="utf-8").splitlines()
        (gen_dir / "TraceData.tla").write_text(trace_to_tla.convert(lines), encoding="ascii")
        meta_dir = job_dir / "states"
        log_file = job_dir / "tlc.log"
        result_file = job_dir / "result.tsv"
        spec = f"{spec_dir.name}Trace"
        row = "\t".join(
            [
                job_id,
                str(spec_dir),
                f"{spec}.tla",
                f"{spec}.cfg",
                str(gen_dir),
                str(meta_dir),
                str(log_file),
                str(result_file),
                json_prop,
            ]
        )
        return row, log_file, result_file

    def _run_batch_manifest(
        self,
        work_root: Path,
        rows: list[str],
        *,
        timeout: int = 60,
        classes_dir: Path | None = None,
        worker_jvm_opts: tuple[str, ...] = (),
    ) -> None:
        assert TLA2TOOLS_JAR is not None
        manifest = work_root / "manifest.tsv"
        manifest.write_text("".join(f"{row}\n" for row in rows), encoding="utf-8")
        cls_dir = classes_dir or self._classes_dir
        result = run_process(
            [
                "java",
                "-Xmx128m",
                "-XX:TieredStopAtLevel=1",
                "-cp",
                f"{cls_dir}{os.pathsep}{TLA2TOOLS_JAR}",
                "TraceBatchRunner",
                "--manifest",
                str(manifest),
                "--workers",
                "1",
                "--timeout",
                str(timeout),
                "--lib",
                str(MODELS / "lib"),
                "--jar",
                str(TLA2TOOLS_JAR),
                "--classes",
                str(cls_dir),
                "--worker-tmp-root",
                str(work_root / "workers"),
                "--worker-jvm-opt",
                "-XX:TieredStopAtLevel=1",
                *(arg for opt in worker_jvm_opts for arg in ("--worker-jvm-opt", opt)),
            ],
            capture_output=True,
            text=True,
            timeout=timeout + 30,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def _read_result(self, result_file: Path) -> tuple[int, int]:
        code_str, pid_str = result_file.read_text(encoding="utf-8").strip().split("\t")
        return int(code_str), int(pid_str)

    def _trace_check_env(self, cache_dir: Path, **extra: str) -> dict[str, str]:
        assert TLA2TOOLS_JAR is not None
        env = os.environ.copy()
        env["TLA2TOOLS_JAR"] = str(TLA2TOOLS_JAR)
        env["TRACE_CHECK_CACHE_DIR"] = str(cache_dir)
        env.update(extra)
        return env

    def test_valid_traces_pass_in_single_persistent_worker_jvm(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            specs = [
                (
                    "j1",
                    MODELS / "smoke/Counter",
                    MODELS / "smoke/Counter/traces/counts_after_reset.ndjson",
                ),
                (
                    "j2",
                    MODELS / "SendOnce",
                    MODELS / "SendOnce/traces/repeated_release_keeps_newer_claim.ndjson",
                ),
                (
                    "j3",
                    MODELS / "CreditSpend",
                    MODELS / "CreditSpend/traces/retry_after_failed_enqueue.ndjson",
                ),
            ]
            rows = []
            outputs = []
            for job_id, spec_dir, trace in specs:
                row, log_file, result_file = self._prepare_trace_job(work, job_id, spec_dir, trace)
                rows.append(row)
                outputs.append((job_id, log_file, result_file))

            self._run_batch_manifest(work, rows)
            pids = set()
            for job_id, log_file, result_file in outputs:
                code, pid = self._read_result(result_file)
                pids.add(pid)
                log_text = log_file.read_text(encoding="utf-8")
                self.assertNotEqual(code, 0, f"{job_id} unexpectedly returned 0:\n{log_text}")
                self.assertIn("Invariant TraceIncomplete is violated", log_text, job_id)
            self.assertEqual(len(pids), 1, f"expected 1 persistent worker JVM, saw PIDs {pids}")

    def test_a_warning_from_the_worker_jvm_does_not_replace_its_handshake(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            counter = MODELS / "smoke/Counter"
            row, log_file, result_file = self._prepare_trace_job(
                work, "j1", counter, counter / "traces/counts_after_reset.ndjson"
            )
            new_size_above_heap = ("-Xmx128m", "-XX:MaxNewSize=256m")

            self._run_batch_manifest(work, [row], worker_jvm_opts=new_size_above_heap)

            self._read_result(result_file)
            self.assertIn(
                "Invariant TraceIncomplete is violated", log_file.read_text(encoding="utf-8")
            )
            stderr = "".join(p.read_text() for p in (work / "workers").rglob("worker.stderr.log"))
            self.assertIn("MaxNewSize", stderr)

    def test_corrupted_trace_fails_with_path_and_tlc_diagnostic(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            send_once_dir = root / "SendOnce"
            send_once_dir.mkdir()
            corrupt = send_once_dir / "corrupt.ndjson"
            shutil.copy(
                MODELS / "SendOnce/traces/second_claim_wins_rejected_at_2.ndjson",
                corrupt,
            )
            counts_file = root / "counts.txt"
            env = self._trace_check_env(
                self._classes_dir,
                TRACE_CHECK_JOBS="1",
                BAUKIT_GATE_COUNTS=str(counts_file),
            )
            result = run_process(
                ["sh", str(TRACE_CHECK), str(corrupt)],
                capture_output=True,
                text=True,
                env=env,
                timeout=60,
            )
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn(
                f"FAIL  {corrupt.resolve()}: expected accepted, got rejected at line 2",
                result.stdout,
            )
            self.assertIn("line 2: ", result.stdout)
            self.assertEqual(counts_file.read_text(encoding="utf-8").strip(), "checked 1 traces")

    def _verdicts_of_changed_begin(self, changes: dict[str, tuple[str, str]], batch: str):
        """The verdict per change of the first Begin, which is line 2 of an accepted trace."""
        golden = (MODELS / "SyncPull/traces/erase_forces_resync.ndjson").read_text(encoding="utf-8")
        write, begin, *rest = golden.splitlines(keepends=True)
        with tempfile.TemporaryDirectory() as tmp:
            traces = Path(tmp).resolve() / "SyncPull"
            traces.mkdir()
            for name, (old, new) in changes.items():
                self.assertIn(old, begin)
                changed = "".join([write, begin.replace(old, new), *rest])
                (traces / f"{name}.ndjson").write_text(changed, encoding="utf-8")
            result = run_process(
                ["sh", str(TRACE_CHECK), str(traces)],
                capture_output=True,
                text=True,
                env=self._trace_check_env(
                    self._classes_dir, TRACE_CHECK_JOBS="1", TRACE_CHECK_BATCH=batch
                ),
                timeout=60,
            )
            self.assertEqual(result.stderr, "")
            rows = [row for row in result.stdout.splitlines() if row.startswith(("ok", "FAIL"))]
            return {
                Path(row.split()[1].rstrip(":")).stem: row.split(".ndjson", 1)[1] for row in rows
            }

    def test_a_wrong_begin_names_the_key_and_both_values(self) -> None:
        changes = {
            "unchanged": ('"hi":1', '"hi":1'),
            "wrong_hi": ('"hi":1', '"hi":7'),
            "without_hi": ('"hi":1', ""),
            "wrong_resync": ('"resync":false', '"resync":true'),
            "wrong_isolation": ('"isolation":"RC"', '"isolation":"read committed"'),
            "without_resync": (',"resync":false', ""),
        }
        rejected = ": expected accepted, got rejected at line 2: "
        for batch in ("1", "0"):
            with self.subTest(batch=batch):
                self.assertEqual(
                    self._verdicts_of_changed_begin(changes, batch),
                    {
                        "unchanged": " (accepted)",
                        "wrong_hi": f"{rejected}hi is 7 in the trace, the model expects 1",
                        "without_hi": f'{rejected}missing keys {{"hi"}}',
                        "wrong_resync": f"{rejected}resync is TRUE in the trace, "
                        "the model expects FALSE",
                        "wrong_isolation": f'{rejected}isolation is "read committed" in the trace, '
                        'the model expects one of {"RC", "RR"}',
                        "without_resync": ": expected accepted, got invalid at line 2: "
                        'missing args keys {"resync"}',
                    },
                )

    def test_a_schema_error_names_the_missing_state_keys_and_long_names(self) -> None:
        golden = MODELS / "SyncPull/traces/erase_forces_resync.ndjson"
        text = golden.read_text(encoding="utf-8")
        long_event = "Begin" * 20
        with tempfile.TemporaryDirectory() as tmp:
            traces = Path(tmp) / "SyncPull"
            traces.mkdir()
            (traces / "state.ndjson").write_text(
                text.replace('"state":{"counter":1}', '"state":{}', 1), encoding="utf-8"
            )
            (traces / "event.ndjson").write_text(
                text.replace('"event":"Begin"', f'"event":"{long_event}"', 1), encoding="utf-8"
            )
            for batch in ("1", "0"):
                with self.subTest(batch=batch):
                    result = run_process(
                        ["sh", str(TRACE_CHECK), str(traces)],
                        capture_output=True,
                        text=True,
                        env=self._trace_check_env(
                            self._classes_dir, TRACE_CHECK_JOBS="1", TRACE_CHECK_BATCH=batch
                        ),
                        timeout=60,
                    )
                    self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertIn(
                        'got invalid at line 1: missing state keys {"counter"}\n', result.stdout
                    )
                    self.assertIn(
                        f"got invalid at line 2: unknown event {long_event}\n", result.stdout
                    )

    def test_no_failure_to_pass_poisoning_in_same_worker_jvm(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            counter = MODELS / "smoke/Counter"
            cas = MODELS / "ClientAccountSwitch"
            jobs_spec = [
                ("valid_1", counter, counter / "traces/counts_after_reset.ndjson"),
                ("corrupt_reject", counter, counter / "traces/skips_a_value_rejected_at_2.ndjson"),
                ("valid_2", counter, counter / "traces/counts_after_reset.ndjson"),
                ("corrupt_schema", cas, cas / "traces/misspelled_state_key_invalid_at_1.ndjson"),
                ("valid_3", cas, cas / "traces/account_switch_settled.ndjson"),
            ]
            rows = []
            meta: dict[str, tuple[Path, Path]] = {}
            for job_id, spec_dir, trace in jobs_spec:
                row, log_file, result_file = self._prepare_trace_job(work, job_id, spec_dir, trace)
                rows.append(row)
                meta[job_id] = (log_file, result_file)

            self._run_batch_manifest(work, rows)
            pids = set()
            for job_id, (log_file, result_file) in meta.items():
                code, pid = self._read_result(result_file)
                pids.add(pid)
                log_text = log_file.read_text(encoding="utf-8")
                if job_id.startswith("valid_"):
                    self.assertNotEqual(code, 0, log_text)
                    self.assertIn("Invariant TraceIncomplete is violated", log_text, job_id)
                elif job_id == "corrupt_reject":
                    self.assertEqual(code, 0, log_text)
                    self.assertIn("No error has been found", log_text)
                    self.assertIn('<<"trace cursor", 2>>', log_text)
                else:
                    self.assertNotEqual(code, 0, log_text)
                    self.assertIn('"trace schema error 1: ', log_text)
                    self.assertNotIn("Invariant TraceIncomplete is violated", log_text)
            self.assertEqual(len(pids), 1, f"expected 1 worker JVM for all 5 jobs, saw {pids}")

            send_once = MODELS / "SendOnce"
            e2e_dir = work / "SendOnce"
            e2e_dir.mkdir()
            shutil.copy(
                send_once / "traces/repeated_release_keeps_newer_claim.ndjson",
                e2e_dir / "01_valid.ndjson",
            )
            shutil.copy(
                send_once / "traces/second_claim_wins_rejected_at_2.ndjson",
                e2e_dir / "02_corrupt.ndjson",
            )
            shutil.copy(
                send_once / "traces/repeated_release_keeps_newer_claim.ndjson",
                e2e_dir / "03_valid.ndjson",
            )
            result = run_process(
                ["sh", str(TRACE_CHECK), str(e2e_dir)],
                capture_output=True,
                text=True,
                env=self._trace_check_env(self._classes_dir, TRACE_CHECK_JOBS="1"),
                timeout=60,
            )
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn("01_valid.ndjson (accepted)", result.stdout)
            self.assertIn(
                "02_corrupt.ndjson: expected accepted, got rejected at line 2", result.stdout
            )
            self.assertIn("03_valid.ndjson (accepted)", result.stdout)

    def test_no_pass_to_failure_leakage_in_same_worker_jvm(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            counter = MODELS / "smoke/Counter"
            r1, log1, res1 = self._prepare_trace_job(
                work, "valid_first", counter, counter / "traces/counts_after_reset.ndjson"
            )
            r2, log2, res2 = self._prepare_trace_job(
                work,
                "corrupt_second",
                counter,
                counter / "traces/skips_a_value_rejected_at_2.ndjson",
            )
            self._run_batch_manifest(work, [r1, r2])
            code1, pid1 = self._read_result(res1)
            code2, pid2 = self._read_result(res2)
            self.assertEqual(pid1, pid2)
            self.assertNotEqual(code1, 0)
            self.assertIn("Invariant TraceIncomplete is violated", log1.read_text(encoding="utf-8"))
            self.assertEqual(code2, 0)
            log2_text = log2.read_text(encoding="utf-8")
            self.assertIn("No error has been found", log2_text)
            self.assertIn('<<"trace cursor", 2>>', log2_text)

    def test_different_specs_and_json_property_do_not_leak_in_same_worker_jvm(self) -> None:
        assert TLA2TOOLS_JAR is not None
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            classes = work / "classes"
            shutil.copytree(self._classes_dir, classes)
            probe_src = work / "tlc2/module/TestJsonProbe.java"
            probe_src.parent.mkdir(parents=True)
            probe_src.write_text(JSON_PROBE_JAVA, encoding="utf-8")
            run_process(
                ["javac", "-cp", str(TLA2TOOLS_JAR), "-d", str(classes), str(probe_src)],
                check=True,
                capture_output=True,
                text=True,
                timeout=30,
            )

            spec_a = work / "SpecA"
            spec_a.mkdir()
            (spec_a / "TestJsonProbe.tla").write_text(JSON_PROBE_TLA, encoding="utf-8")
            (spec_a / "SpecA.tla").write_text(
                "---- MODULE SpecA ----\n"
                "EXTENDS Integers, TestJsonProbe\n"
                "CONSTANT ExpectJson\n"
                "VARIABLES a, b\n"
                "ASSUME GetJsonProp = ExpectJson\n"
                "Init == a = 0 /\\ b = 1\n"
                "Next == (a = 0 /\\ a' = 1 /\\ b' = a + b) \\/ (a = 1 /\\ UNCHANGED <<a, b>>)\n"
                "Inv == b <= 2\n"
                "====\n",
                encoding="utf-8",
            )
            first_json = str(work / "first.json")
            second_json = str(work / "second.json")
            (spec_a / "SpecA1.cfg").write_text(
                f'INIT Init\nNEXT Next\nINVARIANT Inv\nCONSTANT ExpectJson = "{first_json}"\n',
                encoding="utf-8",
            )
            (spec_a / "SpecA2.cfg").write_text(
                f'INIT Init\nNEXT Next\nINVARIANT Inv\nCONSTANT ExpectJson = "{second_json}"\n',
                encoding="utf-8",
            )

            spec_b = work / "SpecB"
            spec_b.mkdir()
            (spec_b / "TestJsonProbe.tla").write_text(JSON_PROBE_TLA, encoding="utf-8")
            (spec_b / "SpecB.tla").write_text(
                "---- MODULE SpecB ----\n"
                "EXTENDS Integers, TestJsonProbe\n"
                "CONSTANT Tag\n"
                "VARIABLES x, y, z\n"
                'ASSUME GetJsonProp = "<unset>"\n'
                "Init == x = Tag /\\ y = 10 /\\ z = 20\n"
                "Next == UNCHANGED <<x, y, z>>\n"
                "Inv == y + z = 30\n"
                "====\n",
                encoding="utf-8",
            )
            (spec_b / "SpecB.cfg").write_text(
                "INIT Init\nNEXT Next\nINVARIANT Inv\nCONSTANT Tag = m_tag\n",
                encoding="utf-8",
            )

            rows = []
            results = []
            for job_id, sdir, sfile, cfile, jprop in (
                ("a1", spec_a, "SpecA.tla", "SpecA1.cfg", first_json),
                ("b_unset", spec_b, "SpecB.tla", "SpecB.cfg", ""),
                ("a2", spec_a, "SpecA.tla", "SpecA2.cfg", second_json),
            ):
                jdir = work / job_id
                log_file = jdir / "tlc.log"
                res_file = jdir / "result.tsv"
                rows.append(
                    "\t".join(
                        [
                            job_id,
                            str(sdir),
                            sfile,
                            cfile,
                            "",
                            str(jdir / "states"),
                            str(log_file),
                            str(res_file),
                            jprop,
                        ]
                    )
                )
                results.append((job_id, log_file, res_file))

            self._run_batch_manifest(work, rows, classes_dir=classes)
            pids = set()
            for job_id, log_file, res_file in results:
                code, pid = self._read_result(res_file)
                pids.add(pid)
                log_text = log_file.read_text(encoding="utf-8")
                self.assertEqual(code, 0, f"{job_id} failed:\n{log_text}")
                self.assertIn("No error has been found", log_text, job_id)
            self.assertEqual(len(pids), 1, f"expected 1 worker JVM, saw {pids}")

    def test_runner_without_its_state_reset_misjudges_later_traces(self) -> None:
        assert TLA2TOOLS_JAR is not None
        reset_call = "resetTlcStaticState(specDir, jsonProp);"
        source = RUNNER_SRC.read_text(encoding="utf-8")
        self.assertEqual(source.count(reset_call), 1)
        traces = (
            MODELS / "smoke/Counter/traces/counts_after_reset.ndjson",
            MODELS / "SendOnce/traces/repeated_release_keeps_newer_claim.ndjson",
            MODELS / "CreditSpend/traces/retry_after_failed_enqueue.ndjson",
        )
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            broken_src = work / "TraceBatchRunner.java"
            broken_src.write_text(source.replace(reset_call, ""), encoding="utf-8")
            broken_classes = work / "classes"
            run_process(
                ["javac", "-cp", str(TLA2TOOLS_JAR), "-d", str(broken_classes), str(broken_src)],
                check=True,
                capture_output=True,
                text=True,
                timeout=60,
            )
            accepted = {}
            for runner, classes in (("shipped", self._classes_dir), ("broken", broken_classes)):
                jobs = [
                    self._prepare_trace_job(work / runner, f"j{index}", trace.parent.parent, trace)
                    for index, trace in enumerate(traces)
                ]
                self._run_batch_manifest(
                    work / runner, [row for row, _, _ in jobs], classes_dir=classes
                )
                accepted[runner] = [
                    "Invariant TraceIncomplete is violated" in log.read_text(encoding="utf-8")
                    for _, log, _ in jobs
                ]
            self.assertEqual(accepted["shipped"], [True, True, True])
            self.assertTrue(accepted["broken"][0])
            self.assertIn(False, accepted["broken"])

    def test_scripts_leave_no_trace_exploration_spec_beside_the_models(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            models = Path(tmp) / "models"
            shutil.copytree(MODELS / "lib", models / "lib")
            shutil.copytree(MODELS / "tools", models / "tools")
            shutil.copytree(MODELS / "smoke/Counter", models / "Counter")
            for script in (CHECK_SCRIPT, TRACE_CHECK):
                shutil.copy(script, models / script.name)
            (Path(tmp) / "scripts").mkdir()
            shutil.copy(ROOT / "scripts/trace_to_tla.py", Path(tmp) / "scripts")
            unsafe = models / "Unsafe"
            unsafe.mkdir()
            (unsafe / "Unsafe.tla").write_text(
                "---- MODULE Unsafe ----\n"
                "EXTENDS Naturals\n"
                "VARIABLE x\n"
                "Init == x = 0\n"
                "Next == x < 3 /\\ x' = x + 1\n"
                "Safe == x < 2\n"
                "====\n",
                encoding="utf-8",
            )
            config = "INIT Init\nNEXT Next\n"
            (unsafe / "Unsafe.cfg").write_text(config, encoding="utf-8")
            (unsafe / "Unsafe_current.cfg").write_text(
                f"{config}INVARIANT Safe\n", encoding="utf-8"
            )
            before = sorted(models.rglob("*"))
            trace = str(models / "Counter/traces/counts_after_reset.ndjson")
            for batch, *command in (
                ("1", "check.sh", "Unsafe"),
                ("1", "trace-check.sh", trace),
                ("0", "trace-check.sh", trace),
            ):
                result = run_process(
                    ["sh", str(models / command[0]), *command[1:]],
                    capture_output=True,
                    text=True,
                    env=self._trace_check_env(
                        self._classes_dir,
                        TRACE_CHECK_BATCH=batch,
                        TLC_DURATION_CACHE=str(Path(tmp) / "durations.tsv"),
                    ),
                    timeout=60,
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(sorted(models.rglob("*")), before)

    def test_projected_traces_match_fallback_and_report_counts(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target_dir = root / "JobLease"
            target_dir.mkdir()
            for name in (
                "sim_seed4.ndjson",
                "sim_seed4_fail_logged_as_success_rejected_at_9.ndjson",
                "unknown_args_key_invalid_at_1.ndjson",
            ):
                shutil.copy(MODELS / "JobLease/traces" / name, target_dir / name)

            batch_counts = root / "batch.counts"
            fallback_counts = root / "fallback.counts"
            batch = run_process(
                ["sh", str(TRACE_CHECK), str(target_dir)],
                capture_output=True,
                text=True,
                env=self._trace_check_env(
                    self._classes_dir,
                    TRACE_CHECK_JOBS="2",
                    TRACE_CHECK_BATCH="1",
                    BAUKIT_GATE_COUNTS=str(batch_counts),
                ),
                timeout=60,
            )
            fallback = run_process(
                ["sh", str(TRACE_CHECK), str(target_dir)],
                capture_output=True,
                text=True,
                env=self._trace_check_env(
                    self._classes_dir,
                    TRACE_CHECK_JOBS="2",
                    TRACE_CHECK_BATCH="0",
                    BAUKIT_GATE_COUNTS=str(fallback_counts),
                ),
                timeout=60,
            )
            self.assertEqual(batch.returncode, 0, batch.stdout + batch.stderr)
            self.assertEqual(fallback.returncode, 0, fallback.stdout + fallback.stderr)
            verdicts = [row for row in fallback.stdout.splitlines() if not row.startswith("note  ")]
            self.assertEqual(sorted(batch.stdout.splitlines()), sorted(verdicts))
            self.assertEqual(batch_counts.read_text(encoding="utf-8"), "checked 3 traces\n")
            self.assertEqual(
                batch_counts.read_text(encoding="utf-8"),
                fallback_counts.read_text(encoding="utf-8"),
            )

    def test_sigterm_kills_worker_jvms_and_cleans_scratch_dirs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            models_dir = root / "models"
            models_dir.mkdir()
            shutil.copy(TRACE_CHECK, models_dir / "trace-check.sh")
            shutil.copytree(MODELS / "lib", models_dir / "lib")
            shutil.copytree(MODELS / "tools", models_dir / "tools")
            scripts_dir = root / "scripts"
            scripts_dir.mkdir()
            shutil.copy(ROOT / "scripts/trace_to_tla.py", scripts_dir / "trace_to_tla.py")

            slow = models_dir / "Slow"
            (slow / "traces").mkdir(parents=True)
            (slow / "SlowTrace.tla").write_text(
                "---- MODULE SlowTrace ----\n"
                "EXTENDS Naturals, Sequences, TLC, TraceData\n"
                "VARIABLE x\n"
                "Init == x = 0\n"
                "Next == x < 10000000 /\\ x' = x + 1\n"
                "TraceIncomplete == x < 10000001\n"
                "====\n",
                encoding="utf-8",
            )
            (slow / "SlowTrace.cfg").write_text(
                "INIT Init\nNEXT Next\nINVARIANT TraceIncomplete\n",
                encoding="utf-8",
            )
            trace_line = (
                '{"v":1,"model":"Slow","seq":1,"clock":0,"node":"n1",'
                '"event":"Tick","args":{},"state":{}}\n'
            )
            (slow / "traces/slow1.ndjson").write_text(trace_line, encoding="utf-8")
            (slow / "traces/slow2.ndjson").write_text(trace_line, encoding="utf-8")

            scratch_parent = root / "tmp"
            scratch_parent.mkdir()
            env = self._trace_check_env(
                self._classes_dir,
                TMPDIR=str(scratch_parent),
                TRACE_CHECK_JOBS="2",
            )
            proc = start_process(
                ["sh", str(models_dir / "trace-check.sh"), str(slow / "traces")],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                env=env,
            )
            expected_workers = 2
            min_descendants = expected_workers + 1
            worker_pids: set[int] = set()
            try:
                deadline = time.monotonic() + 20.0
                while time.monotonic() < deadline:
                    worker_dirs = list(scratch_parent.glob("*/workers/slot-*"))
                    current = descendant_pids(proc.pid)
                    if len(worker_dirs) >= expected_workers and len(current) >= min_descendants:
                        worker_pids = current
                        break
                    self.assertIsNone(proc.poll(), "trace-check.sh exited before SIGTERM")
                    time.sleep(0.1)
                self.assertTrue(worker_pids, "worker JVMs did not start in time")

                proc.send_signal(signal.SIGTERM)
                stdout, stderr = proc.communicate(timeout=15)
                self.assertNotEqual(proc.returncode, 0, stdout + stderr)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)

            reap_deadline = time.monotonic() + 5.0
            while time.monotonic() < reap_deadline and any(pid_alive(p) for p in worker_pids):
                time.sleep(0.1)
            survivors = [pid for pid in worker_pids if pid_alive(pid)]
            self.assertEqual(
                survivors, [], f"orphan worker processes survived SIGTERM: {survivors}"
            )
            self.assertEqual(
                list(scratch_parent.iterdir()),
                [],
                f"scratch directories were not cleaned: {list(scratch_parent.iterdir())}",
            )

    def test_default_worker_and_fallback_jvms_cap_heap_at_1g(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            log_file = root / "java-args.log"
            real_java = JAVA_BIN
            assert real_java is not None
            wrapper = bin_dir / "java"
            wrapper.write_text(
                f'#!/bin/sh\nprintf "%s\\n" "$*" >> "{log_file}"\nexec "{real_java}" "$@"\n',
                encoding="utf-8",
            )
            wrapper.chmod(0o755)

            trace = MODELS / "smoke/Counter/traces/counts_after_reset.ndjson"
            base_env = self._trace_check_env(self._classes_dir, TRACE_CHECK_JOBS="1")
            base_env["PATH"] = f"{bin_dir}:{base_env['PATH']}"
            base_env.pop("TRACE_CHECK_WORKER_JVM_OPTS", None)

            batch = run_process(
                ["sh", str(TRACE_CHECK), str(trace)],
                capture_output=True,
                text=True,
                env={**base_env, "TRACE_CHECK_BATCH": "1"},
                timeout=60,
            )
            self.assertEqual(batch.returncode, 0, batch.stdout + batch.stderr)

            fallback = run_process(
                ["sh", str(TRACE_CHECK), str(trace)],
                capture_output=True,
                text=True,
                env={**base_env, "TRACE_CHECK_BATCH": "0"},
                timeout=60,
            )
            self.assertEqual(fallback.returncode, 0, fallback.stdout + fallback.stderr)

            invocations = log_file.read_text(encoding="utf-8").splitlines()
            batch_calls = [line for line in invocations if "TraceBatchRunner" in line]
            fallback_calls = [line for line in invocations if "tlc2.TLC" in line]
            self.assertTrue(batch_calls, invocations)
            self.assertTrue(fallback_calls, invocations)
            self.assertTrue(
                any("--worker-jvm-opt -Xmx1g" in line for line in batch_calls),
                batch_calls,
            )
            self.assertTrue(
                all("-Xmx1g" in line for line in fallback_calls),
                fallback_calls,
            )


if __name__ == "__main__":
    unittest.main()
