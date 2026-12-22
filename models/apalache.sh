#!/bin/sh
# Proves with Apalache that the IndInv of a model is inductive, so its safety
# invariants hold for traces of any length at the constants of its CInit.
# A model takes part when models/<Name>/<Name>.tla defines IndInv. It must define
#   CInit         the constants, as in <Name>.cfg
#   IndInit       every typed state that satisfies IndInv
#   Safety        the invariants of <Name>.cfg
#   IndInitIsEmpty  a predicate some IndInit state violates, so the proof is
#                 not about an empty set of states
# and the script checks:
#   Init => IndInv, IndInv /\ Next => IndInv', IndInv => Safety, and that
#   Apalache finds an IndInit state that violates IndInitIsEmpty.
# A model that also defines IndInvWeakened and IndInitWeakened (a known-bad
# invariant with one conjunct dropped) must get a counterexample to induction,
# like <Name>_current.cfg must for TLC.
# Up to APALACHE_JOBS (default BAUKIT_GATE_WORKERS, else 4) independent checks
# run in parallel, each with its own output and temp directory.
# Usage: models/apalache.sh [Name ...]
set -eu

root=$(cd "$(dirname "$0")" && pwd)
jar=${APALACHE_JAR:-$root/../.tools/bin/apalache}
jobs=${APALACHE_JOBS:-${BAUKIT_GATE_WORKERS:-4}}

case $jobs in
    '' | *[!0-9]* | 0)
        printf 'apalache.sh: jobs must be a positive integer, got %s\n' "$jobs" >&2
        exit 2
        ;;
esac
if [ -z "${APALACHE_JOBS:-}" ] && [ "$jobs" -gt 4 ]; then
    jobs=4
fi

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

failures=0
passed=0
violation_exit=12
total_jobs=0
heavy_ids=''
light_ids=''

apalache() {
    idx=$1
    dir=$2
    spec=$3
    log=$4
    shift 4
    out_dir="$scratch/out-$idx"
    tmp_dir="$scratch/tmp-$idx"
    mkdir -p "$out_dir" "$tmp_dir"
    status=0
    (
        exit_if_stopping
        cd "$dir"
        exec java -Xmx"${APALACHE_HEAP:-4g}" "-Djava.io.tmpdir=$tmp_dir" \
            -jar "$jar" check --out-dir="$out_dir" --cinit=CInit "$@" "$spec.tla"
    ) >"$log" 2>&1 &
    wait "$!" || status=$?
    ended_pid=$!
    return "$status"
}

run_check_flags() {
    idx=$1
    dir=$2
    spec=$3
    label=$4
    log=$5
    case $label in
        initiation)
            apalache "$idx" "$dir" "$spec" "$log" --init=Init --inv=IndInv --length=0
            ;;
        consecution)
            apalache "$idx" "$dir" "$spec" "$log" --init=IndInit --next=Next --inv=IndInv --length=1
            ;;
        safety)
            apalache "$idx" "$dir" "$spec" "$log" --init=IndInit --inv=Safety --length=0
            ;;
        non-empty)
            apalache "$idx" "$dir" "$spec" "$log" --init=IndInit --inv=IndInitIsEmpty --length=0
            ;;
        weakened)
            apalache "$idx" "$dir" "$spec" "$log" \
                --init=IndInitWeakened --next=Next --inv=IndInvWeakened --length=1
            ;;
        *)
            printf 'unknown check label %s\n' "$label" >"$log"
            return 1
            ;;
    esac
}

run_job() {
    idx=$1
    IFS="$tab" read -r spec label expect <"$scratch/job-$idx.meta"
    dir="$root/$spec"
    log="$scratch/job-$idx.log"
    out="$scratch/job-$idx.out"
    status=0
    run_check_flags "$idx" "$dir" "$spec" "$label" "$log" || status=$?
    took=$(grep -o 'Total time: [0-9.]* sec' "$log" | tail -n 1 || true)
    if [ "$expect" = pass ] && [ "$status" -eq 0 ]; then
        printf 'ok    %s %s: %s\n' "$spec" "$label" "$took" >"$out"
        printf 'pass\n' >"$scratch/job-$idx.status"
    elif [ "$expect" = violation ] && [ "$status" -eq "$violation_exit" ]; then
        printf 'ok    %s %s (expected counterexample): %s\n' "$spec" "$label" "$took" >"$out"
        printf 'pass\n' >"$scratch/job-$idx.status"
    else
        {
            printf 'FAIL  %s %s expected %s, apalache exited %s\n' "$spec" "$label" "$expect" "$status"
            grep -vE 'holds|^WARNING' "$log" | tail -n 40 || true
        } >"$out"
        printf 'fail\n' >"$scratch/job-$idx.status"
    fi
}

run_worker() {
    trap - EXIT
    ended_pid=${!:-}
    trap 'trap "" HUP INT TERM; write_stop_file; stop_last_child; exit 143' HUP INT TERM
    exit_if_stopping
    for idx in $heavy_ids $light_ids; do
        # uutils mkdir before 0.11 (Ubuntu 26.04) can return 0 on a concurrent EEXIST;
        # noclobber uses O_EXCL directly in the shell
        # (https://github.com/uutils/coreutils/commit/bf423f388d543b9180db6b7283d82b301f138913).
        (set -o noclobber && : >"$scratch/claimed.$idx") 2>/dev/null || continue
        run_job "$idx"
    done
}

defines() {
    grep -q "^$2 ==" "$1"
}

enqueue_check() {
    spec=$1
    label=$2
    expect=$3
    bucket=$4
    total_jobs=$((total_jobs + 1))
    printf '%s\t%s\t%s\n' "$spec" "$label" "$expect" >"$scratch/job-$total_jobs.meta"
    if [ "$bucket" = heavy ]; then
        heavy_ids="$heavy_ids $total_jobs"
    else
        light_ids="$light_ids $total_jobs"
    fi
}

enqueue_model() {
    spec=$1
    dir="$root/$spec"
    file="$dir/$spec.tla"
    if [ ! -f "$file" ] || ! defines "$file" IndInv; then
        printf 'FAIL  %s: %s defines no IndInv\n' "$spec" "$file"
        failures=$((failures + 1))
        return
    fi
    enqueue_check "$spec" initiation pass light
    enqueue_check "$spec" consecution pass heavy
    enqueue_check "$spec" safety pass light
    enqueue_check "$spec" non-empty violation light
    if defines "$file" IndInvWeakened; then
        enqueue_check "$spec" weakened violation heavy
    fi
}

if [ "$#" -eq 0 ]; then
    for dir in "$root"/*/; do
        name=$(basename "$dir")
        if [ -f "$dir/$name.tla" ] && defines "$dir/$name.tla" IndInv; then
            enqueue_model "$name"
        fi
    done
else
    for spec in "$@"; do
        enqueue_model "$spec"
    done
fi

if [ "$total_jobs" -gt 0 ]; then
    worker_count=$jobs
    if [ "$worker_count" -gt "$total_jobs" ]; then
        worker_count=$total_jobs
    fi
    if [ "$worker_count" -eq 1 ]; then
        for idx in $heavy_ids $light_ids; do
            run_job "$idx"
        done
    else
        worker=0
        while [ "$worker" -lt "$worker_count" ]; do
            run_worker &
            worker_pids="$worker_pids $!"
            worker=$((worker + 1))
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
        printf 'FAIL  internal error: Apalache job %s produced no output\n' "$idx"
    fi
    if [ -f "$scratch/job-$idx.status" ] && [ "$(cat "$scratch/job-$idx.status")" = pass ]; then
        passed=$((passed + 1))
    else
        failures=$((failures + 1))
    fi
    idx=$((idx + 1))
done

[ -z "${BAUKIT_GATE_COUNTS:-}" ] || echo "checked $passed Apalache proofs" >>"$BAUKIT_GATE_COUNTS"
[ "$failures" -eq 0 ]
