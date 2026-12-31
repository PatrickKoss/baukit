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
# BAUKIT_MODELS_SHARD=K/N runs every Nth config, starting with the Kth.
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

shard=${BAUKIT_MODELS_SHARD:-1/1}
shard_number=${shard%%/*}
shard_count=${shard#"$shard_number"}
shard_count=${shard_count#/}
require_positive_integer 'the number in BAUKIT_MODELS_SHARD' "$shard_number"
require_positive_integer 'the count in BAUKIT_MODELS_SHARD' "$shard_count"
if [ "$shard_number" -gt "$shard_count" ]; then
    printf 'check.sh: BAUKIT_MODELS_SHARD must be K/N with K <= N, got %s\n' "$shard" >&2
    exit 2
fi

safety_violation=12
liveness_violation=13

tab=$(printf '\t')
run_start_ts=$(date +%s)
if [ -n "${TLC_DURATION_CACHE:-}" ]; then
    cache_file=$TLC_DURATION_CACHE
elif [ -n "${XDG_CACHE_HOME:-}" ]; then
    cache_file="$XDG_CACHE_HOME/baukit/tlc-durations.tsv"
elif [ -n "${HOME:-}" ]; then
    cache_file="$HOME/.cache/baukit/tlc-durations.tsv"
else
    cache_file=''
fi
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
report_running() {
    now=$(date +%s)
    for running_file in "$scratch"/running.*; do
        [ -f "$running_file" ] || continue
        IFS="$tab" read -r start_ts spec cfg <"$running_file" || continue
        case $start_ts in
            '' | *[!0-9]*) continue ;;
        esac
        elapsed=$((now - start_ts))
        [ "$elapsed" -ge 0 ] || elapsed=0
        printf 'running %s/%s (%ss)\n' "$spec" "$cfg" "$elapsed"
    done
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
    trap '' HUP INT TERM
    write_stop_file
    report_running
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
            -workers "$tlc_workers" -deadlock -cleanup -metadir "$state_dir" \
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
    start_ts=$(date +%s)
    printf '%s\t%s\t%s\n' "$start_ts" "$spec" "$cfg" >"$scratch/running.$idx"
    if [ "$expect" = violation ] && [ "$heavy" = no ]; then
        tlc "$idx" "$root/$spec" "$spec" "$cfg" "$slot_workers" -Xmx1g -XX:TieredStopAtLevel=1
    else
        tlc "$idx" "$root/$spec" "$spec" "$cfg" "$slot_workers" -Xmx2g
    fi
    exit_if_stopping
    end_ts=$(date +%s)
    rm -f "$scratch/running.$idx"
    elapsed=$((end_ts - start_ts))
    [ "$elapsed" -ge 0 ] || elapsed=0
    printf '%s\n' "$elapsed" >"$scratch/job-$idx.dur"
    if [ "$expect" = pass ]; then
        if [ "$tlc_status" -eq 0 ] && grep -q 'No error has been found' "$log"; then
            line=$(printf 'ok    %s/%s: (%ss) %s' "$spec" "$cfg" "$elapsed" "$(summary "$log")")
            printf '%s\n' "$line"
            printf 'pass\n' >"$scratch/job-$idx.status"
        else
            line=$(printf 'FAIL  %s/%s expected pass: (%ss) %s(TLC exited %s)' "$spec" "$cfg" "$elapsed" "$(summary "$log")" "$tlc_status")
            printf '%s\n' "$line"
            {
                printf '%s\n' "$line"
                tail -n 40 "$log"
            } >"$out"
            printf 'fail\n' >"$scratch/job-$idx.status"
        fi
    else
        if violation_status "$tlc_status" && grep -qE 'is violated|was violated|were violated' "$log"; then
            line=$(printf 'ok    %s/%s (expected violation): (%ss) %s' "$spec" "$cfg" "$elapsed" "$(summary "$log")")
            printf '%s\n' "$line"
            printf 'pass\n' >"$scratch/job-$idx.status"
        else
            line=$(printf 'FAIL  %s/%s expected violation: (%ss) %s(TLC exited %s)' "$spec" "$cfg" "$elapsed" "$(summary "$log")" "$tlc_status")
            printf '%s\n' "$line"
            {
                printf '%s\n' "$line"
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

found_configs=0
total_jobs=0
failures=0
passed=0

enqueue_run() {
    spec=$1
    cfg=$2
    expect=$3
    found_configs=$((found_configs + 1))
    [ $(((found_configs - shard_number) % shard_count)) -eq 0 ] || return 0
    total_jobs=$((total_jobs + 1))
    if is_heavy_cfg "$root/$spec/$cfg"; then
        heavy=yes
        if [ "$expect" = pass ]; then
            rank=2
        else
            rank=1
        fi
    else
        heavy=no
        rank=0
    fi
    printf '%s\t%s\t%s\t%s\n' "$spec" "$cfg" "$expect" "$heavy" >"$scratch/job-$total_jobs.meta"
    printf '%s\t%s\t%s\t%s\n' "$total_jobs" "$spec" "$cfg" "$rank" >>"$scratch/queue.tsv"
}

order_queue() {
    awk -v cache="$cache_file" '
        BEGIN {
            FS = "\t"
            OFS = "\t"
            longest = 1000000
            if (cache != "") {
                while ((getline line < cache) > 0) {
                    n = split(line, f, "\t")
                    if (n >= 2 && f[1] ~ /^[0-9]+$/) dur[f[2]] = f[1] + 0
                }
                close(cache)
            }
        }
        {
            key = $2 "/" $3
            unmeasured = $4 > 0 ? longest : -1
            d = (key in dur) ? dur[key] : unmeasured
            print d, $4, $1
        }
    ' "$scratch/queue.tsv" | sort -t "$tab" -k1,1nr -k2,2nr -k3,3n | cut -f3 | tr '\n' ' '
}

update_duration_cache() {
    [ -n "$cache_file" ] || return 0
    cache_dir=$(dirname "$cache_file")
    mkdir -p "$cache_dir" 2>/dev/null || return 0
    tmp_cache="$cache_dir/.tlc-durations.$$.tmp"
    if awk -v cache="$cache_file" '
        BEGIN {
            FS = "\t"
            OFS = "\t"
            if (cache != "") {
                while ((getline line < cache) > 0) {
                    n = split(line, f, "\t")
                    if (n >= 2 && f[1] ~ /^[0-9]+$/) dur[f[2]] = f[1]
                }
                close(cache)
            }
        }
        { dur[$2] = $1 }
        END {
            for (k in dur) print dur[k], k
        }
    ' "$scratch/durations.tsv" >"$tmp_cache" 2>/dev/null; then
        mv -f "$tmp_cache" "$cache_file" 2>/dev/null || rm -f "$tmp_cache"
    else
        rm -f "$tmp_cache"
    fi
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

queue_ids=''
if [ "$total_jobs" -gt 0 ]; then
    queue_ids=$(order_queue)
fi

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
    if [ -f "$scratch/job-$idx.status" ] && [ "$(cat "$scratch/job-$idx.status")" = pass ]; then
        passed=$((passed + 1))
        IFS="$tab" read -r spec cfg _ _ <"$scratch/job-$idx.meta"
        printf '%s\t%s/%s\n' "$(cat "$scratch/job-$idx.dur")" "$spec" "$cfg" >>"$scratch/durations.tsv"
    else
        failures=$((failures + 1))
        if [ -f "$scratch/job-$idx.out" ]; then
            cat "$scratch/job-$idx.out"
        else
            printf 'FAIL  internal error: TLC job %s produced no output\n' "$idx"
        fi
    fi
    idx=$((idx + 1))
done
if [ -f "$scratch/durations.tsv" ]; then
    update_duration_cache
fi
total_elapsed=$(($(date +%s) - run_start_ts))
[ "$total_elapsed" -ge 0 ] || total_elapsed=0
printf 'summary: %s passed, %s failed, %s total (%ss)\n' "$passed" "$failures" "$((passed + failures))" "$total_elapsed"

[ -z "${BAUKIT_GATE_COUNTS:-}" ] || echo "checked $passed TLC runs" >>"$BAUKIT_GATE_COUNTS"
[ "$failures" -eq 0 ]
