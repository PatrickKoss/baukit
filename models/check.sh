#!/bin/sh
# Model-checks every TLA+ model under models/.
#   models/<Name>/<Name>.cfg          must pass (fixed design)
#   models/<Name>/<Name>*_current.cfg must report a violation (today's code)
#   models/<Name>/<Name>_*_fixed.cfg  must pass (more fixed-design settings)
# TLC's exit status has to agree with its output, so a run that crashes or cannot
# parse a spec is neither a pass nor a violation.
# Other .cfg files (for example residual/*.cfg and <Name>Trace.cfg) are not run.
# lib/ (shared trace modules), smoke/ (the trace-check smoke spec) and tools/
# (the trace batch runner) hold no models; models/trace-check.sh runs the trace specs.
# Independent configs run concurrently within a bounded thread budget
# (BAUKIT_GATE_WORKERS, else TLC_WORKERS, else 4), respecting TLC_WORKERS as
# the per-JVM worker cap. Each run uses its own -metadir and java.io.tmpdir.
# Usage: models/check.sh [Name | Name/Config.cfg ...]
set -eu

root=$(cd "$(dirname "$0")" && pwd)
jar=${TLA2TOOLS_JAR:-$(dirname "$root")/.tools/bin/tla2tools}
if [ ! -f "$jar" ]; then
    printf 'missing %s; run scripts/install-deploy-tools.sh --only tla2tools\n' "$jar" >&2
    exit 1
fi

require_positive_integer() {
    case $2 in
        '' | *[!0-9]* | 0)
            printf 'check.sh: %s must be a positive integer, got %s\n' "$1" "$2" >&2
            exit 2
            ;;
    esac
}

if [ -n "${TLC_WORKERS:-}" ]; then
    require_positive_integer TLC_WORKERS "$TLC_WORKERS"
fi
if [ -n "${BAUKIT_GATE_WORKERS:-}" ]; then
    require_positive_integer BAUKIT_GATE_WORKERS "$BAUKIT_GATE_WORKERS"
fi
budget=${BAUKIT_GATE_WORKERS:-${TLC_WORKERS:-4}}
tlc_cap=${TLC_WORKERS:-$budget}
if [ "$tlc_cap" -gt "$budget" ]; then
    tlc_cap=$budget
fi

safety_violation=12
liveness_violation=13

tab=$(printf '\t')
scratch=$(mktemp -d)
# dash drops a signal that reaches a new child before it reset its traps, so a stop writes this file
# first and each child looks for it, see
# https://git.kernel.org/pub/scm/utils/dash/dash.git/tree/src/trap.c?h=v0.5.12#n94
stop_file="$scratch/stop"
worker_pids=''
ended_pid=''

write_stop_file() {
    echo stopping >"$stop_file" || true
}
exit_if_stopping() {
    [ ! -e "$stop_file" ] || exit 143
}
stop_last_child() {
    if [ "${!:-}" != "$ended_pid" ]; then
        kill "$!" 2>/dev/null || true
        wait "$!" 2>/dev/null || true
        ended_pid=$!
    fi
}
cleanup() {
    trap '' HUP INT TERM
    write_stop_file
    for pid in $worker_pids; do
        kill "$pid" 2>/dev/null || true
    done
    stop_last_child
    for pid in $worker_pids; do
        wait "$pid" 2>/dev/null || true
    done
    worker_pids=''
    rm -rf "$scratch"
}
cleanup_and_exit() {
    cleanup
    trap - EXIT
    exit "$1"
}
trap cleanup EXIT
trap 'cleanup_and_exit 129' HUP
trap 'cleanup_and_exit 130' INT
trap 'cleanup_and_exit 143' TERM

tlc() {
    idx=$1
    dir=$2
    spec=$3
    cfg=$4
    tlc_workers=$5
    shift 5
    tmp_dir="$scratch/tmp-$idx"
    state_dir="$scratch/states-$idx"
    log="$scratch/job-$idx.log"
    # TLC copies its standard modules into java.io.tmpdir and deletes them at the end. Two runs that
    # share the directory delete each other's modules.
    mkdir -p "$tmp_dir"
    (
        exit_if_stopping
        cd "$dir"
        exec java "$@" -XX:+UseParallelGC "-Djava.io.tmpdir=$tmp_dir" -cp "$jar" tlc2.TLC \
            -workers "$tlc_workers" -deadlock -cleanup -noGenerateSpecTE -metadir "$state_dir" \
            -config "$cfg" "$spec.tla"
    ) >"$log" 2>&1 &
    tlc_status=0
    wait "$!" || tlc_status=$?
    ended_pid=$!
}

violation_status() {
    [ "$1" -eq "$safety_violation" ] || [ "$1" -eq "$liveness_violation" ]
}

summary() {
    grep -E '^[0-9]+ states generated|is violated|was violated|were violated|No error has been found|^Finished in' "$1" | tr '\n' ' ' || true
}

run_job() {
    idx=$1
    slot_workers=$2
    IFS="$tab" read -r spec cfg expect heavy <"$scratch/job-$idx.meta"
    log="$scratch/job-$idx.log"
    out="$scratch/job-$idx.out"
    if [ "$expect" = violation ] && [ "$heavy" = no ]; then
        tlc "$idx" "$root/$spec" "$spec" "$cfg" "$slot_workers" -Xmx1g -XX:TieredStopAtLevel=1
    else
        tlc "$idx" "$root/$spec" "$spec" "$cfg" "$slot_workers" -Xmx2g
    fi
    if [ "$expect" = pass ]; then
        if [ "$tlc_status" -eq 0 ] && grep -q 'No error has been found' "$log"; then
            printf 'ok    %s/%s: %s\n' "$spec" "$cfg" "$(summary "$log")" >"$out"
            printf 'pass\n' >"$scratch/job-$idx.status"
        else
            {
                printf 'FAIL  %s/%s expected pass: %s(TLC exited %s)\n' "$spec" "$cfg" "$(summary "$log")" "$tlc_status"
                tail -n 40 "$log"
            } >"$out"
            printf 'fail\n' >"$scratch/job-$idx.status"
        fi
    else
        if violation_status "$tlc_status" && grep -qE 'is violated|was violated|were violated' "$log"; then
            printf 'ok    %s/%s (expected violation): %s\n' "$spec" "$cfg" "$(summary "$log")" >"$out"
            printf 'pass\n' >"$scratch/job-$idx.status"
        else
            {
                printf 'FAIL  %s/%s expected violation: %s(TLC exited %s)\n' "$spec" "$cfg" "$(summary "$log")" "$tlc_status"
                tail -n 40 "$log"
            } >"$out"
            printf 'fail\n' >"$scratch/job-$idx.status"
        fi
    fi
}

run_worker() {
    slot_workers=$1
    trap - EXIT
    ended_pid=${!:-}
    trap 'trap "" HUP INT TERM; write_stop_file; stop_last_child; exit 143' HUP INT TERM
    exit_if_stopping
    for idx in $queue_ids; do
        # uutils mkdir before 0.11 (Ubuntu 26.04) can return 0 on a concurrent EEXIST;
        # noclobber uses O_EXCL directly in the shell
        # (https://github.com/uutils/coreutils/commit/bf423f388d543b9180db6b7283d82b301f138913).
        (set -o noclobber && : >"$scratch/claimed.$idx") 2>/dev/null || continue
        run_job "$idx" "$slot_workers"
    done
}

is_heavy_cfg() {
    grep -qE '^[[:space:]]*PROPERT(Y|IES)([[:space:]]|$)' "$1"
}

total_jobs=0
failures=0
passed=0
pass_heavy_ids=''
viol_heavy_ids=''
standard_ids=''

enqueue_run() {
    spec=$1
    cfg=$2
    expect=$3
    total_jobs=$((total_jobs + 1))
    if is_heavy_cfg "$root/$spec/$cfg"; then
        heavy=yes
        if [ "$expect" = pass ]; then
            pass_heavy_ids="$total_jobs $pass_heavy_ids"
        else
            viol_heavy_ids="$total_jobs $viol_heavy_ids"
        fi
    else
        heavy=no
        standard_ids="$standard_ids $total_jobs"
    fi
    printf '%s\t%s\t%s\t%s\n' "$spec" "$cfg" "$expect" "$heavy" >"$scratch/job-$total_jobs.meta"
}

if [ "$#" -eq 0 ]; then
    for dir in "$root"/*/; do
        name=$(basename "$dir")
        case $name in
            lib | smoke | tools) ;;
            *) set -- "$@" "$name" ;;
        esac
    done
fi

enqueue_config() {
    spec=${1%%/*}
    cfg=${1#*/}
    if [ ! -f "$root/$spec/$spec.tla" ] || [ ! -f "$root/$spec/$cfg" ]; then
        printf 'FAIL  %s: missing %s.tla or %s\n' "$1" "$spec" "$cfg"
        failures=$((failures + 1))
        return
    fi
    case $cfg in
        *_current.cfg) enqueue_run "$spec" "$cfg" violation ;;
        *) enqueue_run "$spec" "$cfg" pass ;;
    esac
}

for spec in "$@"; do
    case $spec in
        */*)
            enqueue_config "$spec"
            continue
            ;;
    esac
    if [ ! -f "$root/$spec/$spec.tla" ] || [ ! -f "$root/$spec/$spec.cfg" ]; then
        printf 'FAIL  %s: missing %s.tla or %s.cfg\n' "$spec" "$spec" "$spec"
        failures=$((failures + 1))
        continue
    fi
    enqueue_run "$spec" "$spec.cfg" pass
    for cfg in "$root/$spec/$spec"_*_fixed.cfg; do
        [ ! -f "$cfg" ] || enqueue_run "$spec" "$(basename "$cfg")" pass
    done
done

for spec in "$@"; do
    case $spec in */*) continue ;; esac
    for cfg in "$root/$spec/$spec"*_current.cfg; do
        [ ! -f "$cfg" ] || enqueue_run "$spec" "$(basename "$cfg")" violation
    done
done

queue_ids="$pass_heavy_ids $viol_heavy_ids $standard_ids"

if [ "$total_jobs" -gt 0 ]; then
    max_jvms=4
    if [ "$total_jobs" -eq 1 ] || [ "$budget" -eq 1 ]; then
        for idx in $queue_ids; do
            run_job "$idx" "$tlc_cap"
        done
    else
        if [ "$tlc_cap" -eq 1 ]; then
            primary_workers=1
        elif [ "$budget" -ge 6 ]; then
            primary_workers=4
            [ "$primary_workers" -le "$tlc_cap" ] || primary_workers=$tlc_cap
        else
            primary_workers=$((budget - 1))
            [ "$primary_workers" -le "$tlc_cap" ] || primary_workers=$tlc_cap
        fi
        extra_slots=$((budget - primary_workers))
        max_extra=$((total_jobs - 1))
        if [ "$extra_slots" -gt "$max_extra" ]; then
            extra_slots=$max_extra
        fi
        if [ $((1 + extra_slots)) -gt "$max_jvms" ]; then
            extra_slots=$((max_jvms - 1))
        fi

        run_worker "$primary_workers" &
        worker_pids="$!"
        slot=0
        while [ "$slot" -lt "$extra_slots" ]; do
            run_worker 1 &
            worker_pids="$worker_pids $!"
            slot=$((slot + 1))
        done
        for pid in $worker_pids; do
            wait "$pid" || true
        done
        ended_pid=$!
        worker_pids=''
    fi
fi

idx=1
while [ "$idx" -le "$total_jobs" ]; do
    if [ -f "$scratch/job-$idx.out" ]; then
        cat "$scratch/job-$idx.out"
    else
        printf 'FAIL  internal error: TLC job %s produced no output\n' "$idx"
    fi
    if [ -f "$scratch/job-$idx.status" ] && [ "$(cat "$scratch/job-$idx.status")" = pass ]; then
        passed=$((passed + 1))
    else
        failures=$((failures + 1))
    fi
    idx=$((idx + 1))
done

[ -z "${BAUKIT_GATE_COUNTS:-}" ] || echo "checked $passed TLC runs" >>"$BAUKIT_GATE_COUNTS"
[ "$failures" -eq 0 ]
