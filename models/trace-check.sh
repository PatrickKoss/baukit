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
# models/<Name>/<Name>Trace.tla runs with <Name>Trace.cfg in its own TLC
# (-workers 1); the files run in parallel.
#
# The verdict is inverted: the cfg's INVARIANT TraceIncomplete is violated
# only when a behavior matched every line, so a violation means accepted and
# "No error has been found" means rejected. TraceProgress prints the cursor
# each time it reaches a new line; the last value is the first unmatched line.
# Usage: models/trace-check.sh [trace.ndjson | traces-dir ...]
# A directory named after a model (BAUKIT_TRACE_DIR/<Model>) is checked
# against models/<Model>. When models/<Name>/<Name>Trace.project names an args
# key, each value's lines are checked as a trace of their own (see
# check_projected).
# `baukit models trace` runs an embedded copy for products: BAUKIT_MODELS_DIR names
# the product's models directory, BAUKIT_TRACE_LIB the directory with
# BaukitTrace.tla and BAUKIT_TRACE_CONVERTER the trace_to_tla.py to run.
set -eu

root=${BAUKIT_MODELS_DIR:-$(cd "$(dirname "$0")" && pwd)}
repo=$(dirname "$root")
lib=${BAUKIT_TRACE_LIB:-$root/lib}
converter=${BAUKIT_TRACE_CONVERTER:-$repo/scripts/trace_to_tla.py}
jar=${TLA2TOOLS_JAR:-$repo/.tools/bin/tla2tools}
jar=$(cd "$(dirname "$jar")" && pwd)/$(basename "$jar")
budget=${TRACE_CHECK_TIMEOUT:-120}
jobs=${TRACE_CHECK_JOBS:-4}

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
    schema=$(sed -n 's/^<<"trace schema error", \([0-9][0-9]*\), .*/\1/p' "$log" | head -n 1)
    if [ "$status" -eq 124 ]; then
        printf 'timeout after %ss\n' "$budget"
    elif [ -n "$schema" ] && [ "$status" -ne 0 ]; then
        printf 'invalid at line %s\n' "$schema"
    elif [ "$status" -ne 0 ] && grep -q 'Invariant TraceIncomplete is violated' "$log"; then
        printf 'accepted\n'
    elif [ "$status" -eq 0 ] && grep -q 'No error has been found' "$log"; then
        line=$(sed -n 's/^<<"trace cursor", \([0-9][0-9]*\)>>$/\1/p' "$log" | tail -n 1)
        printf 'rejected at line %s\n' "${line:-?}"
    else
        printf 'error\n'
    fi
}

# Converts one NDJSON file and runs TLC on it in $2; writes the verdict to
# $2/verdict and a schema or conversion problem to $2/problem.
run_tlc() {
    work=$2
    mkdir -p "$work/tmp"
    : >"$work/problem"
    if ! python3 -I "$converter" "$1" "$work/generated" 2>"$work/convert.log"; then
        printf 'error\n' >"$work/verdict"
        printf ': %s' "$(cat "$work/convert.log")" >"$work/problem"
        return 0
    fi
    log=$work/tlc.log
    status=0
    # TLC copies modules found on the classpath into java.io.tmpdir; a shared
    # /tmp lets parallel runs read each other's TraceData.
    (
        cd "$dir"
        timeout "$budget" java -XX:+UseParallelGC "-Djava.io.tmpdir=$work/tmp" -cp "$jar:$lib:$work/generated" \
            tlc2.TLC -workers 1 -cleanup -metadir "$work/states" -config "$spec.cfg" "$spec.tla"
    ) >"$log" 2>&1 || status=$?
    verdict_of "$status" "$log" >"$work/verdict"
    problem=$(sed -n 's/^<<"trace schema error", [0-9]*, "\(.*\)">>$/: \1/p' "$log" | head -n 1)
    printf '%s' "$problem" | sed 's/\\"/"/g' >"$work/problem"
}

# <Model>Trace.project names an args key. The trace is split by its value and
# every part is checked on its own; the verdict is that of the part that fails
# first in the original line order, with its line number mapped back.
check_projected() {
    parts=$scratch/parts
    if ! python3 -I "$converter" --project "$1" "$trace" "$parts" 2>"$scratch/convert.log"; then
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
    # A golden trace sits in models/<Model>/traces/; a fresh one from a test
    # sits in $BAUKIT_TRACE_DIR/<Model>/ and is checked against models/<Model>.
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
    scratch=$(mktemp -d)
    trap 'rm -rf "$scratch"' EXIT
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

traces=$(list_traces "$@")
if [ -z "$traces" ]; then
    printf 'FAIL  no trace files found\n'
    exit 1
fi
printf '%s\n' "$traces" | xargs -P "$jobs" -I {} sh "$0" --one {}
