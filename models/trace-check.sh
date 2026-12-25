#!/bin/sh
# Validates NDJSON traces against the TLA+ trace specs.
#   models/<Name>/traces/*.ndjson                  must be accepted
#   models/<Name>/traces/*_rejected_at_<N>.ndjson  must be rejected, with
#                                                  line N the first unmatched
#   models/<Name>/traces/*_invalid_at_<N>.ndjson   must fail the event schema
#                                                  (ASSUME TraceSchemaValid)
#                                                  first at line N
# models/smoke/<Name>/traces follow the same rule. Each trace is converted by
# scripts/trace_to_tla.py into a TraceData module in a scratch directory, then
# models/<Name>/<Name>Trace.tla runs with <Name>Trace.cfg in TLC (-workers 1).
# By default traces and projected parts run through TraceBatchRunner in a pool
# of persistent worker JVMs; when TraceBatchRunner.java or javac is absent, it
# falls back to one JVM per trace and prints a "note" line with the reason.
#
# The verdict is inverted: the cfg's INVARIANT TraceIncomplete is violated
# only when a behavior matched every line, so a violation means accepted and
# "No error has been found" means rejected. TraceProgress prints the cursor
# each time it reaches a new line; the last value is the first unmatched line.
# When a logged value kept a step from matching that line, the verdict names it.
# TLC's exit status has to agree with the text, so a crash, a parse error or an
# out-of-memory is an error and never a verdict on the trace.
# Usage: models/trace-check.sh [trace.ndjson | traces-dir ...]
# A directory named after a model (BAUKIT_TRACE_DIR/<Model>) is checked
# against models/<Model>. When models/<Name>/<Name>Trace.project names an args
# key, each value's lines are checked as a trace of their own (see
# check_projected).
set -eu

root=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$root")
jar=${TLA2TOOLS_JAR:-$repo/.tools/bin/tla2tools}
jar=$(cd "$(dirname "$jar")" && pwd)/$(basename "$jar")
budget=${TRACE_CHECK_TIMEOUT:-120}
jobs=${TRACE_CHECK_JOBS:-4}
runner_src=$root/tools/TraceBatchRunner.java
assumption_false=10
invariant_violated=12

require_positive_integer() {
    case $2 in
        '' | *[!0-9]* | 0)
            printf 'trace-check.sh: %s must be a positive integer, got %s\n' "$1" "$2" >&2
            exit 2
            ;;
    esac
}

require_positive_integer TRACE_CHECK_TIMEOUT "$budget"
require_positive_integer TRACE_CHECK_JOBS "$jobs"

scratch=''
ended_pid=''
tmp_classes=''

cleanup() {
    trap '' HUP INT TERM
    echo stopping >"$stop_file" || true
    if [ "${!:-}" != "$ended_pid" ]; then
        kill "$!" 2>/dev/null || true
        wait "$!" 2>/dev/null || true
    fi
    rm -rf "$scratch"
    [ -z "$tmp_classes" ] || rm -rf "$tmp_classes"
}

cleanup_and_exit() {
    cleanup
    trap - EXIT
    exit "$1"
}

# dash drops a signal that reaches a new child before it reset its traps, so a stop writes this file
# first and each child looks for it, see
# https://git.kernel.org/pub/scm/utils/dash/dash.git/tree/src/trap.c?h=v0.5.12#n94
exit_if_stopping() {
    [ ! -e "$stop_file" ] || exit 143
}

make_scratch() {
    scratch=$(mktemp -d)
    stop_file=$scratch/stop
    trap cleanup EXIT
    trap 'cleanup_and_exit 129' HUP
    trap 'cleanup_and_exit 130' INT
    trap 'cleanup_and_exit 143' TERM
}

expected_verdict() {
    case $1 in
        *_rejected_at_*.ndjson)
            line=${1##*_rejected_at_}
            line=${line%.ndjson}
            case $line in
                '' | *[!0-9]*) printf 'error\n' ;;
                *) printf 'rejected at line %s\n' "$line" ;;
            esac
            ;;
        *_invalid_at_*.ndjson)
            line=${1##*_invalid_at_}
            line=${line%.ndjson}
            case $line in
                '' | *[!0-9]*) printf 'error\n' ;;
                *) printf 'invalid at line %s\n' "$line" ;;
            esac
            ;;
        *_rejected* | *_invalid*) printf 'error\n' ;;
        *) printf 'accepted\n' ;;
    esac
}

verdict_of() {
    status=$1
    log=$2
    schema=$(sed -n 's/^"trace schema error \([0-9][0-9]*\): .*/\1/p' "$log" | head -n 1)
    if [ "$status" -eq 124 ]; then
        printf 'timeout after %ss\n' "$budget"
    elif [ -n "$schema" ] && [ "$status" -eq "$assumption_false" ]; then
        printf 'invalid at line %s\n' "$schema"
    elif [ "$status" -eq "$invariant_violated" ] && grep -q 'Invariant TraceIncomplete is violated' "$log"; then
        printf 'accepted\n'
    elif [ "$status" -eq 0 ] && grep -q 'No error has been found' "$log"; then
        line=$(sed -n 's/^<<"trace cursor", \([0-9][0-9]*\)>>$/\1/p' "$log" | tail -n 1)
        printf 'rejected at line %s\n' "${line:-?}"
    else
        printf 'error\n'
    fi
}

problem_of() {
    case $1 in
        invalid\ at\ line\ *) kind='schema error' ;;
        rejected\ at\ line\ *) kind=mismatch ;;
        *) return 0 ;;
    esac
    problem=$(sed -n "s/^\"trace $kind ${1##* }: \\(.*\\)\"\$/: \\1/p" "$2" | tail -n 1)
    printf '%s' "$problem" | sed 's/\\"/"/g'
}

run_tlc() {
    work=$2
    mkdir -p "$work/tmp"
    : >"$work/problem"
    if ! python3 -B -I "$repo/scripts/trace_to_tla.py" "$1" "$work/generated" 2>"$work/convert.log"; then
        printf 'error\n' >"$work/verdict"
        printf ': %s' "$(cat "$work/convert.log")" >"$work/problem"
        return 0
    fi
    log=$work/tlc.log
    status=0
    # TLC copies modules found on the classpath into java.io.tmpdir; a shared
    # /tmp lets parallel runs read each other's TraceData.
    (
        exit_if_stopping
        cd "$dir"
        exec timeout --foreground "$budget" java -Xmx1g -XX:+UseParallelGC "-Djava.io.tmpdir=$work/tmp" -cp "$jar:$root/lib:$work/generated" \
            tlc2.TLC -workers 1 -cleanup -metadir "$work/states" -config "$spec.cfg" "$spec.tla"
    ) >"$log" 2>&1 &
    wait "$!" || status=$?
    ended_pid=$!
    verdict=$(verdict_of "$status" "$log")
    printf '%s\n' "$verdict" >"$work/verdict"
    problem_of "$verdict" "$log" >"$work/problem"
}

check_projected() {
    parts=$scratch/parts
    if ! python3 -B -I "$repo/scripts/trace_to_tla.py" --project "$1" "$trace" "$parts" 2>"$scratch/convert.log"; then
        printf 'error\n' >"$scratch/verdict"
        printf ': %s' "$(cat "$scratch/convert.log")" >"$scratch/problem"
        return 0
    fi
    printf 'accepted\n' >"$scratch/verdict"
    : >"$scratch/problem"
    first=
    for part in "$parts"/part-*.ndjson; do
        work=${part%.ndjson}
        run_tlc "$part" "$work"
        verdict=$(cat "$work/verdict")
        case $verdict in
            accepted) continue ;;
            rejected\ at\ line\ [0-9]* | invalid\ at\ line\ [0-9]*)
                line=$(sed -n "${verdict##* }p" "$work.lines")
                if [ -n "$line" ]; then
                    verdict="${verdict% *} $line"
                else
                    verdict=error line=0
                fi
                ;;
            *) line=0 ;;
        esac
        if [ -z "$first" ] || [ "$line" -lt "$first" ]; then
            first=$line
            printf '%s\n' "$verdict" >"$scratch/verdict"
            cp "$work/problem" "$scratch/problem"
            [ ! -f "$work/tlc.log" ] || cp "$work/tlc.log" "$scratch/tlc.log"
        fi
        [ "$first" -ne 0 ] || break
    done
}

check_one() {
    trace=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
    parent=$(dirname "$trace")
    if [ "$(basename "$parent")" = traces ]; then
        dir=$(dirname "$parent")
    else
        dir=$root/$(basename "$parent")
    fi
    spec=$(basename "$dir")Trace
    expect=$(expected_verdict "$(basename "$trace")")
    label=${trace#"$root"/}
    if [ ! -f "$dir/$spec.tla" ] || [ ! -f "$dir/$spec.cfg" ]; then
        printf 'FAIL  %s: missing %s.tla or %s.cfg\n' "$label" "$spec" "$spec"
        return 1
    fi
    make_scratch
    if [ -f "$dir/$spec.project" ]; then
        check_projected "$(cat "$dir/$spec.project")"
    else
        run_tlc "$trace" "$scratch"
    fi
    verdict=$(cat "$scratch/verdict")
    problem=$(cat "$scratch/problem")
    if [ "$verdict" = "$expect" ]; then
        printf 'ok    %s (%s%s)\n' "$label" "$verdict" "$problem"
        return 0
    fi
    printf 'FAIL  %s: expected %s, got %s%s\n' "$label" "$expect" "$verdict" "$problem"
    case $verdict in
        rejected*[0-9] | invalid*[0-9])
            line=${verdict##* }
            printf 'line %s: %s\n' "$line" "$(sed -n "${line}p" "$trace")"
            ;;
        *) [ ! -f "$scratch/tlc.log" ] || tail -n 40 "$scratch/tlc.log" ;;
    esac
    return 1
}

if [ "${1:-}" = --one ]; then
    check_one "$2"
    exit
fi

list_traces() {
    if [ "$#" -eq 0 ]; then
        set -- "$root"/*/traces "$root"/smoke/*/traces
    fi
    for target in "$@"; do
        if [ -d "$target" ]; then
            find "$target" -maxdepth 1 -name '*.ndjson' -type f
        elif [ -f "$target" ]; then
            printf '%s\n' "$target"
        fi
    done | sort
}

compile_batch_runner() {
    javac_ver=$(javac -version 2>&1)
    cache_key=$(python3 -B -I - "$runner_src" "$jar" "$javac_ver" <<'PY'
import hashlib, sys
from pathlib import Path
h = hashlib.sha256()
for path in (Path(sys.argv[1]), Path(sys.argv[2])):
    h.update(path.read_bytes())
    h.update(b"\0")
h.update(sys.argv[3].encode("utf-8"))
print(h.hexdigest()[:24])
PY
    )
    cache_base=${TRACE_CHECK_CACHE_DIR:-${XDG_CACHE_HOME:-${HOME:-/tmp}/.cache}/baukit/trace-batch-runner}
    target_dir=$cache_base/$cache_key
    if [ -f "$target_dir/.ready" ] && [ -f "$target_dir/TraceBatchRunner.class" ]; then
        classes_dir=$target_dir
        return 0
    fi
    if mkdir -p "$cache_base" 2>/dev/null && [ -w "$cache_base" ]; then
        tmp_classes=$cache_base/.build.$$
        rm -rf "$tmp_classes"
        mkdir -p "$tmp_classes"
        if ! javac -cp "$jar" -d "$tmp_classes" "$runner_src"; then
            rm -rf "$tmp_classes"
            return 1
        fi
        : >"$tmp_classes/.ready"
        if mv "$tmp_classes" "$target_dir" 2>/dev/null; then
            classes_dir=$target_dir
        else
            rm -rf "$tmp_classes"
            if [ -f "$target_dir/.ready" ]; then
                classes_dir=$target_dir
            else
                classes_dir=$scratch/classes
                mkdir -p "$classes_dir"
                javac -cp "$jar" -d "$classes_dir" "$runner_src"
            fi
        fi
    else
        classes_dir=$scratch/classes
        mkdir -p "$classes_dir"
        javac -cp "$jar" -d "$classes_dir" "$runner_src"
    fi
}

run_batch() {
    make_scratch

    printf '%s\n' "$traces" >"$scratch/traces.txt"

    python3 -B -I - "$root" "$repo" "$scratch" <<'PY'
import json
import os
import sys
from pathlib import Path

root = Path(sys.argv[1])
repo = Path(sys.argv[2])
scratch = Path(sys.argv[3])
sys.path.insert(0, str(repo / "scripts"))
import trace_to_tla  # noqa: E402 -- local repo script imported after sys.path setup


def expected_verdict(name: str) -> str:
    if name.endswith(".ndjson") and "_rejected_at_" in name:
        line = name.rsplit("_rejected_at_", 1)[1][:-7]
        return f"rejected at line {line}" if line.isdigit() else "error"
    if name.endswith(".ndjson") and "_invalid_at_" in name:
        line = name.rsplit("_invalid_at_", 1)[1][:-7]
        return f"invalid at line {line}" if line.isdigit() else "error"
    if "_rejected" in name or "_invalid" in name:
        return "error"
    return "accepted"


def resolve_trace_path(raw: str) -> Path:
    p = Path(raw)
    return Path(os.path.realpath(p.parent)) / p.name


root_prefix = str(root) + os.sep
plan = []
manifest_rows = []
job_seq = 0
jobs_root = scratch / "jobs"
jobs_root.mkdir(parents=True, exist_ok=True)

for raw in (scratch / "traces.txt").read_text(encoding="utf-8").splitlines():
    if not raw:
        continue
    trace_path = resolve_trace_path(raw)
    parent = trace_path.parent
    if parent.name == "traces":
        spec_dir = parent.parent
    else:
        spec_dir = root / parent.name
    spec = f"{spec_dir.name}Trace"
    expect = expected_verdict(trace_path.name)
    trace_str = str(trace_path)
    label = trace_str[len(root_prefix):] if trace_str.startswith(root_prefix) else trace_str

    spec_tla = spec_dir / f"{spec}.tla"
    spec_cfg = spec_dir / f"{spec}.cfg"
    if not spec_tla.is_file() or not spec_cfg.is_file():
        plan.append({
            "kind": "missing",
            "label": label,
            "spec": spec,
            "trace": trace_str,
            "expect": expect,
        })
        continue

    project_file = spec_dir / f"{spec}.project"
    if project_file.is_file():
        project_spec = project_file.read_text(encoding="utf-8").strip()
        try:
            key, *view = project_spec.split()
            lines = trace_path.read_text(encoding="utf-8").splitlines()
            parts = trace_to_tla.project(lines, key, view[0] if view else None)
        except (OSError, UnicodeDecodeError, ValueError) as error:
            plan.append({
                "kind": "convert_error",
                "label": label,
                "trace": trace_str,
                "expect": expect,
                "problem": f": {trace_str}: {error}",
            })
            continue

        part_entries = []
        for part_idx, part in enumerate(parts, start=1):
            part_lines = [num for num, _ in part]
            part_texts = [text for _, text in part]
            try:
                module_text = trace_to_tla.convert(part_texts)
            except (OSError, UnicodeDecodeError, ValueError) as error:
                part_entries.append({
                    "kind": "convert_error",
                    "lines": part_lines,
                    "problem": f": part-{part_idx}.ndjson: {error}",
                })
                continue
            job_seq += 1
            job_id = f"j{job_seq}"
            job_dir = jobs_root / job_id
            gen_dir = job_dir / "generated"
            gen_dir.mkdir(parents=True, exist_ok=True)
            tla_file = gen_dir / "TraceData.tla"
            tla_file.write_text(module_text, encoding="ascii")
            meta_dir = job_dir / "states"
            log_file = job_dir / "tlc.log"
            result_file = job_dir / "result.tsv"
            part_entries.append({
                "kind": "tlc",
                "job_id": job_id,
                "lines": part_lines,
                "log_file": str(log_file),
                "result_file": str(result_file),
            })
            manifest_rows.append((
                len(module_text),
                "\t".join([
                    job_id,
                    str(spec_dir),
                    f"{spec}.tla",
                    f"{spec}.cfg",
                    str(gen_dir),
                    str(meta_dir),
                    str(log_file),
                    str(result_file),
                    "",
                ]),
            ))
        plan.append({
            "kind": "projected",
            "label": label,
            "trace": trace_str,
            "expect": expect,
            "parts": part_entries,
        })
    else:
        try:
            lines = trace_path.read_text(encoding="utf-8").splitlines()
            module_text = trace_to_tla.convert(lines)
        except (OSError, UnicodeDecodeError, ValueError) as error:
            plan.append({
                "kind": "convert_error",
                "label": label,
                "trace": trace_str,
                "expect": expect,
                "problem": f": {trace_str}: {error}",
            })
            continue
        job_seq += 1
        job_id = f"j{job_seq}"
        job_dir = jobs_root / job_id
        gen_dir = job_dir / "generated"
        gen_dir.mkdir(parents=True, exist_ok=True)
        tla_file = gen_dir / "TraceData.tla"
        tla_file.write_text(module_text, encoding="ascii")
        meta_dir = job_dir / "states"
        log_file = job_dir / "tlc.log"
        result_file = job_dir / "result.tsv"
        plan.append({
            "kind": "single",
            "label": label,
            "trace": trace_str,
            "expect": expect,
            "job_id": job_id,
            "log_file": str(log_file),
            "result_file": str(result_file),
        })
        manifest_rows.append((
            len(module_text),
            "\t".join([
                job_id,
                str(spec_dir),
                f"{spec}.tla",
                f"{spec}.cfg",
                str(gen_dir),
                str(meta_dir),
                str(log_file),
                str(result_file),
                "",
            ]),
        ))

manifest_rows.sort(key=lambda item: item[0], reverse=True)
(scratch / "manifest.tsv").write_text(
    "".join(f"{row}\n" for _, row in manifest_rows),
    encoding="utf-8",
)
(scratch / "plan.json").write_text(json.dumps(plan), encoding="utf-8")
PY

    if [ -s "$scratch/manifest.tsv" ]; then
        classes_dir=''
        compile_batch_runner
        set -- \
            --manifest "$scratch/manifest.tsv" \
            --workers "$jobs" \
            --timeout "$budget" \
            --lib "$root/lib" \
            --jar "$jar" \
            --classes "$classes_dir" \
            --worker-tmp-root "$scratch/workers"
        worker_jvm_opts=${TRACE_CHECK_WORKER_JVM_OPTS--Xmx1g -XX:TieredStopAtLevel=1}
        if [ -n "$worker_jvm_opts" ]; then
            printf '%s\n' "$worker_jvm_opts" | tr ' \t' '\n' >"$scratch/worker-jvm-opts"
            while IFS= read -r opt; do
                [ -n "$opt" ] && set -- "$@" --worker-jvm-opt "$opt"
            done <"$scratch/worker-jvm-opts"
        fi
        (
            exit_if_stopping
            exec java -Xmx128m -XX:TieredStopAtLevel=1 -cp "$classes_dir:$jar" TraceBatchRunner "$@"
        ) &
        coord_status=0
        wait "$!" || coord_status=$?
        ended_pid=$!
        if [ "$coord_status" -ne 0 ]; then
            printf 'FAIL  TraceBatchRunner exited with status %s\n' "$coord_status" >&2
            return 1
        fi
    fi

    python3 -B -I - "$scratch" "$budget" "$assumption_false" "$invariant_violated" <<'PY'
import json
import re
import sys
from pathlib import Path

scratch = Path(sys.argv[1])
budget = int(sys.argv[2])
ASSUMPTION_FALSE = int(sys.argv[3])
INVARIANT_VIOLATED = int(sys.argv[4])
plan = json.loads((scratch / "plan.json").read_text(encoding="utf-8"))

SCHEMA_RE = re.compile(r'^"trace schema error ([0-9]+): (.*)"$')
MISMATCH_RE = re.compile(r'^"trace mismatch ([0-9]+): (.*)"$')
CURSOR_RE = re.compile(r'^<<"trace cursor", ([0-9]+)>>$')
LINE_VERDICT_RE = re.compile(r'^(rejected|invalid) at line ([0-9]+)$')
TAIL_LINE_RE = re.compile(r'^(rejected|invalid).*[0-9]$')


def read_status(result_path: Path) -> int:
    if not result_path.is_file():
        return 1
    first = result_path.read_text(encoding="utf-8").strip().split("\t", 1)[0]
    try:
        return int(first)
    except ValueError:
        return 1


def verdict_of(status: int, log_path: Path) -> tuple[str, str]:
    text = log_path.read_text(encoding="utf-8", errors="replace") if log_path.is_file() else ""
    schema = ""
    schema_problem = ""
    mismatches: dict[str, str] = {}
    cursor = ""
    has_incomplete = False
    has_no_error = False
    for row in text.splitlines():
        if not schema:
            m = SCHEMA_RE.match(row)
            if m:
                schema, schema_problem = m.groups()
        m = MISMATCH_RE.match(row)
        if m:
            mismatches[m.group(1)] = m.group(2)
        if "Invariant TraceIncomplete is violated" in row:
            has_incomplete = True
        if "No error has been found" in row:
            has_no_error = True
        m = CURSOR_RE.match(row)
        if m:
            cursor = m.group(1)
    problem = ""
    if status == 124:
        verdict = f"timeout after {budget}s"
    elif schema and status == ASSUMPTION_FALSE:
        verdict = f"invalid at line {schema}"
        problem = schema_problem
    elif status == INVARIANT_VIOLATED and has_incomplete:
        verdict = "accepted"
    elif status == 0 and has_no_error:
        verdict = f"rejected at line {cursor or '?'}"
        problem = mismatches.get(cursor, "")
    else:
        verdict = "error"
    return verdict, ": " + problem.replace('\\"', '"') if problem else ""


failures = 0
for entry in plan:
    kind = entry["kind"]
    label = entry["label"]
    if kind == "missing":
        spec = entry["spec"]
        print(f"FAIL  {label}: missing {spec}.tla or {spec}.cfg")
        failures += 1
        continue

    expect = entry["expect"]
    trace_path = Path(entry["trace"])
    log_path: Path | None = None

    if kind == "convert_error":
        verdict = "error"
        problem = entry["problem"]
    elif kind == "single":
        log_path = Path(entry["log_file"])
        status = read_status(Path(entry["result_file"]))
        verdict, problem = verdict_of(status, log_path)
    else:
        verdict = "accepted"
        problem = ""
        first: int | None = None
        for part in entry["parts"]:
            if part["kind"] == "convert_error":
                part_verdict = "error"
                part_problem = part["problem"]
                part_log = None
            else:
                part_log = Path(part["log_file"])
                part_status = read_status(Path(part["result_file"]))
                part_verdict, part_problem = verdict_of(part_status, part_log)
            if part_verdict == "accepted":
                continue
            m = LINE_VERDICT_RE.match(part_verdict)
            if m:
                part_line = int(m.group(2))
                lines_map = part["lines"]
                if 1 <= part_line <= len(lines_map):
                    orig_line = lines_map[part_line - 1]
                    part_verdict = f"{m.group(1)} at line {orig_line}"
                    line_key = orig_line
                else:
                    part_verdict = "error"
                    line_key = 0
            else:
                line_key = 0
            if first is None or line_key < first:
                first = line_key
                verdict = part_verdict
                problem = part_problem
                log_path = part_log
            if first == 0:
                break

    if verdict == expect:
        print(f"ok    {label} ({verdict}{problem})")
    else:
        failures += 1
        print(f"FAIL  {label}: expected {expect}, got {verdict}{problem}")
        if TAIL_LINE_RE.match(verdict):
            line_no = int(verdict.rsplit(" ", 1)[1])
            trace_lines = trace_path.read_text(encoding="utf-8", errors="replace").splitlines()
            line_text = trace_lines[line_no - 1] if 1 <= line_no <= len(trace_lines) else ""
            print(f"line {line_no}: {line_text}")
        elif log_path is not None and log_path.is_file():
            for row in log_path.read_text(encoding="utf-8", errors="replace").splitlines()[-40:]:
                print(row)

sys.exit(1 if failures else 0)
PY
}

traces=$(list_traces "$@")
if [ -z "$traces" ]; then
    printf 'FAIL  no trace files found\n'
    exit 1
fi
if [ -n "${BAUKIT_GATE_COUNTS:-}" ]; then
    echo "checked $(printf '%s\n' "$traces" | wc -l) traces" >>"$BAUKIT_GATE_COUNTS"
fi

fallback_reason() {
    if [ "${TRACE_CHECK_BATCH:-1}" = 0 ]; then
        printf 'TRACE_CHECK_BATCH=0\n'
    elif [ ! -f "$runner_src" ]; then
        printf 'tools/TraceBatchRunner.java is missing\n'
    elif ! command -v javac >/dev/null 2>&1; then
        printf 'javac is not on PATH\n'
    fi
}

reason=$(fallback_reason)
if [ -z "$reason" ]; then
    run_batch
else
    printf 'note  the batch runner is off, each trace starts its own JVM: %s\n' "$reason"
    printf '%s\n' "$traces" | xargs -P "$jobs" -I {} sh "$0" --one {}
fi
