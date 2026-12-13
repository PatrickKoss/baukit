#!/bin/sh
# Model-checks every TLA+ model under models/.
#   models/<Name>/<Name>.cfg          must pass (fixed design)
#   models/<Name>/<Name>*_current.cfg must report a violation (today's code)
#   models/<Name>/<Name>_*_fixed.cfg  must pass (more fixed-design settings)
# Other .cfg files (for example residual/*.cfg and <Name>Trace.cfg) are not run.
# lib/ (shared trace modules) and smoke/ (the trace-check smoke spec) hold no
# models; models/trace-check.sh runs the trace specs.
# A run that stops at a violation is short, so it skips the optimizing compiler.
# Usage: models/check.sh [Name ...]
set -eu

root=$(cd "$(dirname "$0")" && pwd)
jar=${TLA2TOOLS_JAR:-$(dirname "$root")/.tools/bin/tla2tools}
if [ ! -f "$jar" ]; then
    printf 'missing %s; run scripts/install-deploy-tools.sh --only tla2tools\n' "$jar" >&2
    exit 1
fi
workers=${TLC_WORKERS:-4}
full_jit=4
quick_jit=1
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT INT TERM
failures=0
passed=0

run_tlc() {
    dir=$1
    spec=$2
    cfg=$3
    jit=$4
    log="$scratch/$spec-$(basename "$cfg" .cfg).log"
    (
        cd "$dir"
        java -XX:TieredStopAtLevel="$jit" -XX:+UseParallelGC -cp "$jar" tlc2.TLC -workers "$workers" -deadlock \
            -cleanup -metadir "$scratch/states-$(basename "$cfg" .cfg)" \
            -config "$cfg" "$spec.tla"
    ) >"$log" 2>&1 || true
    printf '%s\n' "$log"
}

summary() {
    grep -E '^[0-9]+ states generated|is violated|was violated|were violated|No error has been found|^Finished in' "$1" | tr '\n' ' '
}

check() {
    dir=$1
    spec=$2
    cfg=$3
    expect=$4
    jit=$full_jit
    [ "$expect" = pass ] || jit=$quick_jit
    log=$(run_tlc "$dir" "$spec" "$cfg" "$jit")
    if [ "$expect" = pass ] && grep -q 'No error has been found' "$log"; then
        printf 'ok    %s/%s: %s\n' "$spec" "$cfg" "$(summary "$log")"
        passed=$((passed + 1))
    elif [ "$expect" = violation ] && grep -qE 'is violated|was violated|were violated' "$log"; then
        printf 'ok    %s/%s (expected violation): %s\n' "$spec" "$cfg" "$(summary "$log")"
        passed=$((passed + 1))
    else
        printf 'FAIL  %s/%s expected %s\n' "$spec" "$cfg" "$expect"
        tail -n 40 "$log"
        failures=$((failures + 1))
    fi
}

check_model() {
    spec=$1
    dir="$root/$spec"
    if [ ! -f "$dir/$spec.tla" ] || [ ! -f "$dir/$spec.cfg" ]; then
        printf 'FAIL  %s: missing %s.tla or %s.cfg\n' "$spec" "$spec" "$spec"
        failures=$((failures + 1))
        return
    fi
    check "$dir" "$spec" "$spec.cfg" pass
    for cfg in "$dir/$spec"_*_fixed.cfg; do
        [ -f "$cfg" ] || continue
        check "$dir" "$spec" "$(basename "$cfg")" pass
    done
    for cfg in "$dir/$spec"*_current.cfg; do
        [ -f "$cfg" ] || continue
        check "$dir" "$spec" "$(basename "$cfg")" violation
    done
}

if [ "$#" -eq 0 ]; then
    for dir in "$root"/*/; do
        name=$(basename "$dir")
        case $name in
            lib | smoke) continue ;;
        esac
        check_model "$name"
    done
else
    for spec in "$@"; do
        check_model "$spec"
    done
fi

[ -z "${BAUKIT_GATE_COUNTS:-}" ] || echo "checked $passed TLC runs" >>"$BAUKIT_GATE_COUNTS"
[ "$failures" -eq 0 ]
