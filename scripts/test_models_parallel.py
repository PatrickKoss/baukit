import re
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

from process_runner import run_process, start_process

ROOT = Path(__file__).resolve().parents[1]
RENDEZVOUS_SECONDS = 10

FAKE_APALACHE_JAVA = f"""#!/bin/sh
out_dir=""
tmp_dir=""
init=""
inv=""
spec=""
for arg in "$@"; do
  case $arg in
    -Djava.io.tmpdir=*) tmp_dir=${{arg#-Djava.io.tmpdir=}} ;;
    --out-dir=*) out_dir=${{arg#--out-dir=}} ;;
    --init=*) init=${{arg#--init=}} ;;
    --inv=*) inv=${{arg#--inv=}} ;;
    *.tla) spec=${{arg%.tla}} ;;
  esac
done
label="${{spec}}:${{init}}:${{inv}}"
printf '%s\\t%s\\t%s\\n' "$label" "$out_dir" "$tmp_dir" >> "$FAKE_LOG"
: > "$FAKE_DIR/$label.started"
if [ -n "${{HOLD_FILE:-}}" ]; then
  hold_this=yes
  if [ -n "${{HOLD_CFGS:-}}" ]; then
    hold_this=no
    case " $HOLD_CFGS " in *" $cfg "*) hold_this=yes ;; esac
  fi
  if [ "$hold_this" = yes ]; then
    waited=0
    while [ -e "$HOLD_FILE" ] && [ "$waited" -lt 100 ]; do
      sleep 0.05
      waited=$((waited + 1))
    done
  fi
fi
case " ${{PARTNERS:-}} " in
  *" $label "*)
    for partner in ${{PARTNERS:-}}; do
      [ "$partner" = "$label" ] && continue
      waited=0
      until [ -e "$FAKE_DIR/$partner.started" ]; do
        [ "$waited" -ge {RENDEZVOUS_SECONDS} ] && exit 99
        sleep 1
        waited=$((waited + 1))
      done
    done
    ;;
esac
if [ -n "${{SLEEP_LABELS:-}}" ]; then
  case " $SLEEP_LABELS " in *" $label "*) exec sleep 30 ;; esac
fi
echo "Total time: 1.2 sec"
case " ${{FAIL_LABELS:-}} " in *" $label "*) exit 1 ;; esac
case " ${{VIOLATION_LABELS:-}} " in *" $label "*) exit 12 ;; esac
case "$inv" in
  IndInitIsEmpty | IndInvWeakened) exit 12 ;;
esac
exit 0
"""

FAKE_TLC_JAVA = f"""#!/bin/sh
tmp_dir=""
meta_dir=""
workers=""
cfg=""
tiered="no"
xmx=""
prev=""
for arg in "$@"; do
  case $prev in
    -workers) workers=$arg; prev=""; continue ;;
    -metadir) meta_dir=$arg; prev=""; continue ;;
    -config) cfg=$arg; prev=""; continue ;;
  esac
  case $arg in
    -workers | -metadir | -config) prev=$arg ;;
    -Djava.io.tmpdir=*) tmp_dir=${{arg#-Djava.io.tmpdir=}} ;;
    -XX:TieredStopAtLevel=1) tiered="yes" ;;
    -Xmx*) xmx=$arg ;;
  esac
done
printf '%s\\t%s\\t%s\\t%s\\t%s\\t%s\\n' \\
  "$cfg" "$workers" "$meta_dir" "$tmp_dir" "$tiered" "$xmx" >> "$FAKE_LOG"
: > "$FAKE_DIR/$cfg.started"
if [ -n "${{HOLD_FILE:-}}" ]; then
  hold_this=yes
  if [ -n "${{HOLD_CFGS:-}}" ]; then
    hold_this=no
    case " $HOLD_CFGS " in *" $cfg "*) hold_this=yes ;; esac
  fi
  if [ "$hold_this" = yes ]; then
    waited=0
    while [ -e "$HOLD_FILE" ] && [ "$waited" -lt 100 ]; do
      sleep 0.05
      waited=$((waited + 1))
    done
  fi
fi
case " ${{PARTNERS:-}} " in
  *" $cfg "*)
    for partner in ${{PARTNERS:-}}; do
      [ "$partner" = "$cfg" ] && continue
      waited=0
      until [ -e "$FAKE_DIR/$partner.started" ]; do
        [ "$waited" -ge {RENDEZVOUS_SECONDS} ] && exit 99
        sleep 1
        waited=$((waited + 1))
      done
    done
    ;;
esac
case " ${{FAIL_CFGS:-}} " in
  *" $cfg "*)
    echo "Error: unexpected failure"
    exit 1
    ;;
esac
case "$cfg" in
  *_current.cfg)
    echo "Error: Invariant Safety is violated."
    echo "10 states generated, 5 distinct states found, 0 states left on queue."
    echo "Finished in 00s at (2026-01-01 00:00:00)"
    exit 12
    ;;
  *)
    echo "Model checking completed. No error has been found."
    echo "100 states generated, 42 distinct states found, 0 states left on queue."
    echo "Finished in 00s at (2026-01-01 00:00:00)"
    exit 0
    ;;
esac
"""


def write_executable(path: Path, body: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(body, encoding="utf-8")
    path.chmod(0o755)


class ParallelApalacheTests(unittest.TestCase):
    def make_workspace(self, models: dict[str, str]) -> tuple[Path, Path, Path]:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        models_dir = root / "models"
        models_dir.mkdir()
        (models_dir / "apalache.sh").write_text(
            (ROOT / "models/apalache.sh").read_text(encoding="utf-8"),
            encoding="utf-8",
        )
        for name, body in models.items():
            model_dir = models_dir / name
            model_dir.mkdir()
            (model_dir / f"{name}.tla").write_text(body, encoding="utf-8")
        bin_dir = root / "bin"
        write_executable(bin_dir / "java", FAKE_APALACHE_JAVA)
        jar = root / "apalache.jar"
        jar.write_text("", encoding="utf-8")
        fake_dir = root / "fake"
        fake_dir.mkdir()
        return root, jar, fake_dir

    def run_apalache(
        self,
        root: Path,
        jar: Path,
        fake_dir: Path,
        *args: str,
        extra_env: dict[str, str] | None = None,
    ):
        log_file = fake_dir / "calls.tsv"
        counts_file = fake_dir / "counts.txt"
        env = {
            "PATH": f"{root / 'bin'}:/usr/bin:/bin",
            "APALACHE_JAR": str(jar),
            "FAKE_LOG": str(log_file),
            "FAKE_DIR": str(fake_dir),
            "BAUKIT_GATE_COUNTS": str(counts_file),
        }
        if extra_env:
            env.update(extra_env)
        result = run_process(
            ["sh", str(root / "models/apalache.sh"), *args],
            capture_output=True,
            text=True,
            check=False,
            env=env,
        )
        calls = (
            [line.split("\t") for line in log_file.read_text(encoding="utf-8").splitlines()]
            if log_file.exists()
            else []
        )
        counts = counts_file.read_text(encoding="utf-8").strip() if counts_file.exists() else ""
        return result, calls, counts

    def test_checks_run_concurrently_with_isolated_dirs_and_deterministic_order(self):
        spec = "IndInv == TRUE\nIndInvWeakened == TRUE\n"
        root, jar, fake_dir = self.make_workspace({"Alpha": spec, "Beta": spec})
        partners = "Alpha:IndInit:IndInv Alpha:IndInitWeakened:IndInvWeakened Beta:IndInit:IndInv"
        result, calls, counts = self.run_apalache(
            root,
            jar,
            fake_dir,
            extra_env={"BAUKIT_GATE_WORKERS": "4", "PARTNERS": partners},
        )
        expected_proofs = 10
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(len(calls), expected_proofs)
        out_dirs = [row[1] for row in calls]
        tmp_dirs = [row[2] for row in calls]
        self.assertEqual(len(set(out_dirs)), expected_proofs, out_dirs)
        self.assertEqual(len(set(tmp_dirs)), expected_proofs, tmp_dirs)
        self.assertEqual(counts, f"checked {expected_proofs} Apalache proofs")
        lines = result.stdout.splitlines()
        self.assertEqual(
            [line.split(":")[0] for line in lines],
            [
                "ok    Alpha initiation",
                "ok    Alpha consecution",
                "ok    Alpha safety",
                "ok    Alpha non-empty (expected counterexample)",
                "ok    Alpha weakened (expected counterexample)",
                "ok    Beta initiation",
                "ok    Beta consecution",
                "ok    Beta safety",
                "ok    Beta non-empty (expected counterexample)",
                "ok    Beta weakened (expected counterexample)",
            ],
        )

    def test_a_failing_check_fails_without_stopping_siblings_and_tracks_count(self):
        spec = "IndInv == TRUE\nIndInvWeakened == TRUE\n"
        root, jar, fake_dir = self.make_workspace({"Alpha": spec})
        result, calls, counts = self.run_apalache(
            root,
            jar,
            fake_dir,
            extra_env={"BAUKIT_GATE_WORKERS": "3", "FAIL_LABELS": "Alpha:IndInit:IndInv"},
        )
        expected_calls = 5
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertEqual(len(calls), expected_calls)
        self.assertIn("FAIL  Alpha consecution expected pass, apalache exited 1", result.stdout)
        self.assertEqual(counts, "checked 4 Apalache proofs")

    def test_missing_indinv_and_invalid_jobs_fail_cleanly(self):
        root, jar, fake_dir = self.make_workspace({"Broken": "Init == TRUE\n"})
        result, calls, counts = self.run_apalache(root, jar, fake_dir, "Broken")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(calls, [])
        self.assertIn("defines no IndInv", result.stdout)
        self.assertEqual(counts, "checked 0 Apalache proofs")

        bad_jobs, _, _ = self.run_apalache(root, jar, fake_dir, extra_env={"APALACHE_JOBS": "0"})
        usage_exit = 2
        self.assertEqual(bad_jobs.returncode, usage_exit)
        self.assertIn("jobs must be a positive integer", bad_jobs.stderr)

    def test_sigterm_kills_children_and_cleans_scratch(self):
        spec = "IndInv == TRUE\n"
        root, jar, fake_dir = self.make_workspace({"Alpha": spec})
        tmp_parent = root / "tmp"
        tmp_parent.mkdir()
        env = {
            "PATH": f"{root / 'bin'}:/usr/bin:/bin",
            "APALACHE_JAR": str(jar),
            "FAKE_LOG": str(fake_dir / "calls.tsv"),
            "FAKE_DIR": str(fake_dir),
            "TMPDIR": str(tmp_parent),
            "BAUKIT_GATE_WORKERS": "2",
            "SLEEP_LABELS": "Alpha:IndInit:IndInv",
        }
        proc = start_process(
            ["sh", str(root / "models/apalache.sh")],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            env=env,
        )
        deadline = time.monotonic() + RENDEZVOUS_SECONDS
        marker = fake_dir / "Alpha:IndInit:IndInv.started"
        while not marker.exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        self.assertTrue(marker.exists())
        proc.send_signal(signal.SIGTERM)
        proc.wait(timeout=RENDEZVOUS_SECONDS)
        self.assertEqual(list(tmp_parent.iterdir()), [])

    def test_gate_workers_is_capped_at_four_concurrent_jvms(self):
        spec = "IndInv == TRUE\nIndInvWeakened == TRUE\n"
        root, jar, fake_dir = self.make_workspace({"Alpha": spec, "Beta": spec})
        hold_file = fake_dir / "hold"
        hold_file.write_text("", encoding="utf-8")
        env = {
            "PATH": f"{root / 'bin'}:/usr/bin:/bin",
            "APALACHE_JAR": str(jar),
            "FAKE_LOG": str(fake_dir / "calls.tsv"),
            "FAKE_DIR": str(fake_dir),
            "BAUKIT_GATE_WORKERS": "24",
            "HOLD_FILE": str(hold_file),
        }
        proc = start_process(
            ["sh", str(root / "models/apalache.sh")],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        max_jvms = 4
        try:
            deadline = time.monotonic() + RENDEZVOUS_SECONDS
            while len(list(fake_dir.glob("*.started"))) < max_jvms and time.monotonic() < deadline:
                time.sleep(0.05)
            time.sleep(0.2)
            started = list(fake_dir.glob("*.started"))
            self.assertEqual(len(started), max_jvms, started)
        finally:
            hold_file.unlink(missing_ok=True)
            stdout, stderr = proc.communicate(timeout=RENDEZVOUS_SECONDS)
        self.assertEqual(proc.returncode, 0, stdout + stderr)


class ParallelTlcCheckTests(unittest.TestCase):
    def make_workspace(self, models: dict[str, dict[str, str]]) -> tuple[Path, Path, Path]:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        models_dir = root / "models"
        models_dir.mkdir()
        (models_dir / "check.sh").write_text(
            (ROOT / "models/check.sh").read_text(encoding="utf-8"),
            encoding="utf-8",
        )
        for name, files in models.items():
            model_dir = models_dir / name
            model_dir.mkdir()
            for filename, body in files.items():
                (model_dir / filename).write_text(body, encoding="utf-8")
        bin_dir = root / "bin"
        write_executable(bin_dir / "java", FAKE_TLC_JAVA)
        jar = root / "tla2tools.jar"
        jar.write_text("", encoding="utf-8")
        fake_dir = root / "fake"
        fake_dir.mkdir()
        return root, jar, fake_dir

    def run_check(
        self,
        root: Path,
        jar: Path,
        fake_dir: Path,
        *args: str,
        extra_env: dict[str, str] | None = None,
    ):
        log_file = fake_dir / "calls.tsv"
        counts_file = fake_dir / "counts.txt"
        env = {
            "PATH": f"{root / 'bin'}:/usr/bin:/bin",
            "TLA2TOOLS_JAR": str(jar),
            "FAKE_LOG": str(log_file),
            "FAKE_DIR": str(fake_dir),
            "BAUKIT_GATE_COUNTS": str(counts_file),
        }
        if extra_env:
            env.update(extra_env)
        result = run_process(
            ["sh", str(root / "models/check.sh"), *args],
            capture_output=True,
            text=True,
            check=False,
            env=env,
        )
        calls = (
            [line.split("\t") for line in log_file.read_text(encoding="utf-8").splitlines()]
            if log_file.exists()
            else []
        )
        counts = counts_file.read_text(encoding="utf-8").strip() if counts_file.exists() else ""
        return result, calls, counts

    def test_models_run_concurrently_with_isolated_metadirs_and_bounded_workers(self):
        models = {
            "Alpha": {
                "Alpha.tla": "MODULE Alpha\n",
                "Alpha.cfg": "INVARIANTS Safety\n",
                "Alpha_alt_fixed.cfg": "INVARIANTS Safety\n",
                "Alpha_current.cfg": "INVARIANTS Safety\n",
            },
            "Zeta": {
                "Zeta.tla": "MODULE Zeta\n",
                "Zeta.cfg": "PROPERTY Live\n",
                "Zeta_resync_current.cfg": "PROPERTY Live\n",
            },
        }
        root, jar, fake_dir = self.make_workspace(models)
        result, calls, counts = self.run_check(
            root,
            jar,
            fake_dir,
            extra_env={
                "BAUKIT_GATE_WORKERS": "4",
                "TLC_WORKERS": "4",
                "PARTNERS": "Zeta.cfg Zeta_resync_current.cfg",
            },
        )
        expected_runs = 5
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(len(calls), expected_runs)
        self.assertEqual(counts, f"checked {expected_runs} TLC runs")
        meta_dirs = [row[2] for row in calls]
        tmp_dirs = [row[3] for row in calls]
        self.assertEqual(len(set(meta_dirs)), expected_runs, meta_dirs)
        self.assertEqual(len(set(tmp_dirs)), expected_runs, tmp_dirs)

        by_cfg = {row[0]: row for row in calls}
        self.assertEqual(by_cfg["Alpha_current.cfg"][4], "yes")
        self.assertEqual(by_cfg["Alpha_current.cfg"][5], "-Xmx1g")
        self.assertEqual(by_cfg["Zeta_resync_current.cfg"][4], "no")
        self.assertEqual(by_cfg["Zeta_resync_current.cfg"][5], "-Xmx2g")
        self.assertEqual(by_cfg["Alpha.cfg"][5], "-Xmx2g")
        for row in calls:
            self.assertLessEqual(int(row[1]), 3, calls)

        lines = result.stdout.splitlines()
        self.assertRegex(lines[-1], r"^summary: 5 passed, 0 failed, 5 total \(\d+s\)$")
        self.assertEqual(
            sorted(re.sub(r":.*", "", line) for line in lines[:-1]),
            sorted(
                [
                    "ok    Alpha/Alpha.cfg",
                    "ok    Alpha/Alpha_alt_fixed.cfg",
                    "ok    Zeta/Zeta.cfg",
                    "ok    Alpha/Alpha_current.cfg (expected violation)",
                    "ok    Zeta/Zeta_resync_current.cfg (expected violation)",
                ]
            ),
        )

    def test_tlc_workers_override_and_budget_bounds_are_respected(self):
        models = {
            "Alpha": {
                "Alpha.tla": "MODULE Alpha\n",
                "Alpha.cfg": "PROPERTY Live\n",
                "Alpha_current.cfg": "INVARIANTS Safety\n",
            },
            "Beta": {
                "Beta.tla": "MODULE Beta\n",
                "Beta.cfg": "INVARIANTS Safety\n",
            },
        }
        cases = (
            ("4", "2", 2),
            ("4", "1", 1),
            ("1", "4", 1),
            ("8", "4", 4),
        )
        for budget, tlc_workers, max_seen in cases:
            with self.subTest(budget=budget, tlc_workers=tlc_workers):
                root, jar, fake_dir = self.make_workspace(models)
                result, calls, counts = self.run_check(
                    root,
                    jar,
                    fake_dir,
                    extra_env={"BAUKIT_GATE_WORKERS": budget, "TLC_WORKERS": tlc_workers},
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(counts, "checked 3 TLC runs")
                for row in calls:
                    self.assertLessEqual(int(row[1]), max_seen, calls)

    def test_failing_run_reports_failure_and_validates_inputs(self):
        models = {
            "Alpha": {
                "Alpha.tla": "MODULE Alpha\n",
                "Alpha.cfg": "INVARIANTS Safety\n",
                "Alpha_current.cfg": "INVARIANTS Safety\n",
            },
        }
        root, jar, fake_dir = self.make_workspace(models)
        result, calls, counts = self.run_check(
            root,
            jar,
            fake_dir,
            extra_env={
                "BAUKIT_GATE_WORKERS": "2",
                "FAIL_CFGS": "Alpha.cfg",
                "TLC_DURATION_CACHE": str(fake_dir / "durations.tsv"),
            },
        )
        self.assertEqual(result.returncode, 1)
        self.assertEqual(len(calls), 2, calls)
        durations = (fake_dir / "durations.tsv").read_text(encoding="utf-8")
        self.assertRegex(durations, r"^\d+\tAlpha/Alpha_current\.cfg\n$")
        self.assertIn("FAIL  Alpha/Alpha.cfg expected pass:", result.stdout)
        self.assertEqual(counts, "checked 1 TLC runs")

        bad_workers, _, _ = self.run_check(root, jar, fake_dir, extra_env={"TLC_WORKERS": "0"})
        usage_exit = 2
        self.assertEqual(bad_workers.returncode, usage_exit)
        self.assertIn("TLC_WORKERS must be a positive integer", bad_workers.stderr)

    def test_the_shards_together_run_every_config_once(self):
        names = ("Alpha.cfg", "Alpha_more_fixed.cfg", "Alpha_current.cfg", "Alpha_old_current.cfg")
        models = {"Alpha": {"Alpha.tla": "MODULE Alpha\n"} | dict.fromkeys(names, "INVARIANTS S\n")}
        found = []
        for shard in ("1/3", "2/3", "3/3"):
            root, jar, fake_dir = self.make_workspace(models)
            result, calls, counts = self.run_check(
                root, jar, fake_dir, extra_env={"BAUKIT_MODELS_SHARD": shard}
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(counts, f"checked {len(calls)} TLC runs")
            found += re.findall(r"^ok +Alpha/(\S+\.cfg)", result.stdout, re.MULTILINE)
        self.assertEqual(sorted(found), sorted(names))

    def test_a_shard_that_does_not_exist_is_refused(self):
        root, jar, fake_dir = self.make_workspace({})
        for shard in ("4/3", "0/3", "2", "one"):
            with self.subTest(shard=shard):
                result, _, _ = self.run_check(
                    root, jar, fake_dir, extra_env={"BAUKIT_MODELS_SHARD": shard}
                )
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn("BAUKIT_MODELS_SHARD", result.stderr)

    def test_gate_workers_is_capped_at_four_concurrent_tlc_jvms(self):
        models = {
            f"Spec{i}": {
                f"Spec{i}.tla": f"MODULE Spec{i}\n",
                f"Spec{i}.cfg": "INVARIANTS Safety\n",
            }
            for i in range(6)
        }
        root, jar, fake_dir = self.make_workspace(models)
        hold_file = fake_dir / "hold"
        hold_file.write_text("", encoding="utf-8")
        env = {
            "PATH": f"{root / 'bin'}:/usr/bin:/bin",
            "TLA2TOOLS_JAR": str(jar),
            "FAKE_LOG": str(fake_dir / "calls.tsv"),
            "FAKE_DIR": str(fake_dir),
            "BAUKIT_GATE_WORKERS": "24",
            "TLC_WORKERS": "4",
            "HOLD_FILE": str(hold_file),
        }
        proc = start_process(
            ["sh", str(root / "models/check.sh")],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        max_jvms = 4
        try:
            deadline = time.monotonic() + RENDEZVOUS_SECONDS
            while len(list(fake_dir.glob("*.started"))) < max_jvms and time.monotonic() < deadline:
                time.sleep(0.05)
            time.sleep(0.2)
            started = list(fake_dir.glob("*.started"))
            self.assertEqual(len(started), max_jvms, started)
        finally:
            hold_file.unlink(missing_ok=True)
            stdout, stderr = proc.communicate(timeout=RENDEZVOUS_SECONDS)
        self.assertEqual(proc.returncode, 0, stdout + stderr)

    def test_streams_result_before_other_runs_finish_and_prints_summary(self):
        models = {
            "Fast": {
                "Fast.tla": "MODULE Fast\n",
                "Fast.cfg": "INVARIANTS Safety\n",
            },
            "Slow": {
                "Slow.tla": "MODULE Slow\n",
                "Slow.cfg": "INVARIANTS Safety\n",
            },
        }
        root, jar, fake_dir = self.make_workspace(models)
        hold_file = fake_dir / "hold"
        hold_file.write_text("", encoding="utf-8")
        env = {
            "PATH": f"{root / 'bin'}:/usr/bin:/bin",
            "TLA2TOOLS_JAR": str(jar),
            "FAKE_LOG": str(fake_dir / "calls.tsv"),
            "FAKE_DIR": str(fake_dir),
            "BAUKIT_GATE_WORKERS": "2",
            "TLC_WORKERS": "1",
            "HOLD_FILE": str(hold_file),
            "HOLD_CFGS": "Slow.cfg",
            "TLC_DURATION_CACHE": str(fake_dir / "durations.tsv"),
        }
        proc = start_process(
            ["sh", str(root / "models/check.sh")],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        try:
            assert proc.stdout is not None
            first_line = proc.stdout.readline()
            self.assertRegex(first_line, r"^ok    Fast/Fast\.cfg: \(\d+s\) ")
            self.assertIsNone(proc.poll(), "check.sh exited while Slow.cfg was still held")
        finally:
            hold_file.unlink(missing_ok=True)
            rest, stderr = proc.communicate(timeout=RENDEZVOUS_SECONDS)
        self.assertEqual(proc.returncode, 0, first_line + rest + stderr)
        self.assertRegex(rest, r"(?m)^ok    Slow/Slow\.cfg: \(\d+s\) ")
        self.assertRegex(rest, r"(?m)^summary: 2 passed, 0 failed, 2 total \(\d+s\)$")

    def test_signal_reports_running_jobs_and_durations(self):
        models = {
            "Slow": {
                "Slow.tla": "MODULE Slow\n",
                "Slow.cfg": "INVARIANTS Safety\n",
            },
        }
        root, jar, fake_dir = self.make_workspace(models)
        hold_file = fake_dir / "hold"
        hold_file.write_text("", encoding="utf-8")
        env = {
            "PATH": f"{root / 'bin'}:/usr/bin:/bin",
            "TLA2TOOLS_JAR": str(jar),
            "FAKE_LOG": str(fake_dir / "calls.tsv"),
            "FAKE_DIR": str(fake_dir),
            "BAUKIT_GATE_WORKERS": "1",
            "TLC_WORKERS": "1",
            "HOLD_FILE": str(hold_file),
            "HOLD_CFGS": "Slow.cfg",
            "TLC_DURATION_CACHE": str(fake_dir / "durations.tsv"),
        }
        proc = start_process(
            ["sh", str(root / "models/check.sh")],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        try:
            deadline = time.monotonic() + RENDEZVOUS_SECONDS
            while not (fake_dir / "Slow.cfg.started").exists() and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertTrue((fake_dir / "Slow.cfg.started").exists())
            proc.send_signal(signal.SIGTERM)
            stdout, stderr = proc.communicate(timeout=RENDEZVOUS_SECONDS)
        finally:
            hold_file.unlink(missing_ok=True)
        self.assertEqual(proc.returncode, 128 + signal.SIGTERM, stdout + stderr)
        self.assertRegex(stdout, r"(?m)^running Slow/Slow\.cfg \(\d+s\)$")

    def test_duration_cache_starts_longest_runs_first_and_updates_cache(self):
        models = {
            "Alpha": {
                "Alpha.tla": "MODULE Alpha\n",
                "Alpha.cfg": "INVARIANTS Safety\n",
            },
            "Beta": {
                "Beta.tla": "MODULE Beta\n",
                "Beta.cfg": "INVARIANTS Safety\n",
            },
            "Gamma": {
                "Gamma.tla": "MODULE Gamma\n",
                "Gamma.cfg": "INVARIANTS Safety\n",
            },
        }
        root, jar, fake_dir = self.make_workspace(models)
        cache_file = fake_dir / "durations.tsv"
        cache_file.write_text(
            "5\tAlpha/Alpha.cfg\n40\tGamma/Gamma.cfg\n15\tBeta/Beta.cfg\n",
            encoding="utf-8",
        )
        result, calls, _ = self.run_check(
            root,
            jar,
            fake_dir,
            extra_env={
                "BAUKIT_GATE_WORKERS": "1",
                "TLC_WORKERS": "1",
                "TLC_DURATION_CACHE": str(cache_file),
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(
            [row[0] for row in calls],
            ["Gamma.cfg", "Beta.cfg", "Alpha.cfg"],
        )
        updated = cache_file.read_text(encoding="utf-8")
        self.assertIn("\tGamma/Gamma.cfg\n", updated)
        self.assertIn("\tBeta/Beta.cfg\n", updated)
        self.assertIn("\tAlpha/Alpha.cfg\n", updated)

    def test_a_long_run_without_a_known_duration_starts_first(self):
        models = {
            "Known": {
                "Known.tla": "MODULE Known\n",
                "Known.cfg": "INVARIANTS Safety\n",
            },
            "New": {
                "New.tla": "MODULE New\n",
                "New.cfg": "SPECIFICATION Spec\nPROPERTIES Liveness\n",
            },
        }
        root, jar, fake_dir = self.make_workspace(models)
        cache_file = fake_dir / "durations.tsv"
        cache_file.write_text("40\tKnown/Known.cfg\n", encoding="utf-8")
        result, calls, _ = self.run_check(
            root,
            jar,
            fake_dir,
            extra_env={
                "BAUKIT_GATE_WORKERS": "1",
                "TLC_WORKERS": "1",
                "TLC_DURATION_CACHE": str(cache_file),
            },
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual([row[0] for row in calls], ["New.cfg", "Known.cfg"])


if __name__ == "__main__":
    unittest.main()
