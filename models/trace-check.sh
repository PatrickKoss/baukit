#!/bin/sh
# Validates NDJSON traces against the TLA+ trace specs.
#   models/<Name>/traces/*.ndjson            must be accepted
#   models/<Name>/traces/*_rejected.ndjson   must be rejected
# The EWD998Chan smoke test from tlaplus/Examples (pinned in
# models/smoke/EWD998Chan.sources) is downloaded into $tools/trace-smoke and
# follows the same rule; its _rejected copy changes line 3. Each trace runs
# models/<Name>/<Name>Trace.tla with <Name>Trace.cfg in its own TLC
# (-workers 1, depth-first queue); the files run in parallel.
# Usage: models/trace-check.sh [trace.ndjson | traces-dir ...]
set -eu

root=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$root")
tools=${BAUKIT_TOOLS_DIR:-$repo/.tools}
jar=${TLA2TOOLS_JAR:-$tools/bin/tla2tools}
modules=${COMMUNITY_MODULES_JAR:-$tools/bin/community-modules}
smoke=$tools/trace-smoke
budget=${TRACE_CHECK_TIMEOUT:-120}
jobs=${TRACE_CHECK_JOBS:-4}

check_one() {
    trace=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
    dir=$(dirname "$(dirname "$trace")")
    name=$(basename "$dir")
    spec=${name}Trace
    case $(basename "$trace") in
        *_rejected.ndjson) expect=rejected ;;
        *) expect=accepted ;;
    esac
    label=${trace#"$root"/}
    label=${label#"$smoke"/}
    if [ ! -f "$dir/$spec.tla" ] || [ ! -f "$dir/$spec.cfg" ]; then
        printf 'FAIL  %s: missing %s.tla or %s.cfg\n' "$label" "$spec" "$spec"
        return 1
    fi
    scratch=$(mktemp -d)
    trap 'rm -rf "$scratch"' EXIT
    log=$scratch/tlc.log
    status=0
    run_tlc "$dir" "$spec" "$spec.cfg" "$trace" "$scratch/states" >"$log" 2>&1 || status=$?
    verdict=error
    if [ "$status" -eq 0 ] && grep -q 'No error has been found' "$log"; then
        verdict=accepted
    elif grep -q "Postcondition TraceAccepted .* is false" "$log"; then
        verdict=rejected
    elif [ "$status" -eq 124 ]; then
        verdict="timeout after ${budget}s"
    fi
    if [ "$verdict" = "$expect" ]; then
        printf 'ok    %s (%s)\n' "$label" "$verdict"
        return 0
    fi
    printf 'FAIL  %s: expected %s, got %s\n' "$label" "$expect" "$verdict"
    if [ "$verdict" = rejected ]; then
        report_rejection "$dir" "$spec" "$trace" "$scratch" "$log"
    else
        tail -n 40 "$log"
    fi
    return 1
}

queue_flag() {
    if unzip -l "$jar" 2>/dev/null | grep -q 'tlc2/tool/queue/StateDeque.class'; then
        printf '%s\n' -Dtlc2.tool.queue.IStateQueue=StateDeque
    else
        printf '%s\n' -Dbaukit.trace.queue=breadth-first
    fi
}

# Downloads the files in models/smoke/<Name>.sources and checks each sha256.
fetch_smoke() {
    for sources in "$root"/smoke/*.sources; do
        name=$(basename "$sources" .sources)
        dest=$smoke/$name
        mkdir -p "$dest/traces"
        grep -v '^#' "$sources" | while read -r digest file url; do
            if ! printf '%s  %s\n' "$digest" "$dest/$file" | sha256sum -c --status 2>/dev/null; then
                curl -fsSL -o "$dest/$file" "$url"
                printf '%s  %s\n' "$digest" "$dest/$file" | sha256sum -c --status || {
                    printf 'FAIL  %s: sha256 mismatch for %s\n' "$name" "$url" >&2
                    rm -f "$dest/$file"
                    exit 1
                }
            fi
        done
    done
    sed '3s/"rcv":4,"msg":{"type":"pl"}/"rcv":3,"msg":{"type":"pl"}/' \
        "$smoke/EWD998Chan/traces/EWD998ChanTrace.ndjson" \
        >"$smoke/EWD998Chan/traces/EWD998ChanTrace_rejected.ndjson"
}

# run_tlc DIR SPEC CONFIG TRACE METADIR [TLC option ...]
run_tlc() {
    dir=$1
    spec=$2
    config=$3
    trace=$4
    metadir=$5
    shift 5
    (
        cd "$dir"
        TRACE=$trace JSON=$trace timeout "$budget" java -XX:+UseParallelGC \
            "$(queue_flag)" \
            -cp "$jar:$modules:$root/lib" tlc2.TLC -workers 1 -cleanup -noGenerateSpecTE \
            -metadir "$metadir" "$@" -config "$config" "$spec.tla"
    )
}

# Prints the first trace line no behavior could match. For specs built on
# models/lib/BaukitTrace.tla it then reruns TLC until the cursor reaches that
# line and prints the matching prefix that -dumpTrace json wrote.
report_rejection() {
    dir=$1
    spec=$2
    trace=$3
    scratch=$4
    log=$5
    sed -n '/Failed matching/,/^Error:/p' "$log"
    line=$(tr '\n' ' ' <"$log" | sed -n 's/.*Failed matching[^,]* at line", *\([0-9][0-9]*\),.*/\1/p')
    case $line in
        '' | *[!0-9]*) return 0 ;;
    esac
    printf 'first unmatched line %s: %s\n' "$line" "$(sed -n "${line}p" "$trace")"
    cat "$dir/$spec.cfg" >"$scratch/stop.cfg"
    printf '\nINVARIANT\n    TraceCursorBeforeStop\n' >>"$scratch/stop.cfg"
    TRACE_STOP_AT=$line run_tlc "$dir" "$spec" "$scratch/stop.cfg" "$trace" "$scratch/dump-states" \
        -dumpTrace json "$scratch/counterexample.json" >/dev/null 2>&1 || true
    if [ -s "$scratch/counterexample.json" ]; then
        printf 'counterexample (-dumpTrace json):\n'
        cat "$scratch/counterexample.json"
        printf '\n'
    fi
}

if [ "${1:-}" = --one ]; then
    check_one "$2"
    exit
fi

list_traces() {
    if [ "$#" -eq 0 ]; then
        fetch_smoke
        set -- "$root"/*/traces "$smoke"/*/traces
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
