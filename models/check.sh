#!/bin/sh
# Model-checks every TLA+ model under models/.
#   models/<Name>/<Name>.cfg          must pass (fixed design)
#   models/<Name>/<Name>*_current.cfg must report a violation (today's code)
#   models/<Name>/<Name>_*_fixed.cfg  must pass (more fixed-design settings)
# Other .cfg files (for example residual/*.cfg and <Name>Trace.cfg) are not run.
# lib/ (shared trace modules) and smoke/ (the trace-check smoke spec) hold no
# models; models/trace-check.sh runs the trace specs.
# The passing runs take TLC_WORKERS workers one after another. Beside them, one small JVM runs the
# configs that stop at a violation. They are short, so it has one worker and skips the optimizing
# compiler.
# Usage: models/check.sh [Name ...]
set -eu

root=$(cd "$(dirname "$0")" && pwd)
jar=${TLA2TOOLS_JAR:-$(dirname "$root")/.tools/bin/tla2tools}
if [ ! -f "$jar" ]; then
    printf 'missing %s; run scripts/install-deploy-tools.sh --only tla2tools\n' "$jar" >&2
    exit 1
fi
workers=${TLC_WORKERS:-4}
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT INT TERM

tlc() {
    dir=$1
    spec=$2
    cfg=$3
    shift 3
    # TLC copies its standard modules into java.io.tmpdir and deletes them at the end. Two runs that
    # share the directory delete each other's modules.
    mkdir -p "$scratch/tmp-$(basename "$cfg" .cfg)"
    (
        cd "$dir"
        java "$@" -XX:+UseParallelGC "-Djava.io.tmpdir=$scratch/tmp-$(basename "$cfg" .cfg)" -cp "$jar" tlc2.TLC -workers "$workers" -deadlock \
            -cleanup -metadir "$scratch/states-$(basename "$cfg" .cfg)" \
            -config "$cfg" "$spec.tla"
    ) >"$(log_of "$cfg")" 2>&1 || true
}

log_of() {
    printf '%s/%s.log' "$scratch" "$(basename "$1" .cfg)"
}

summary() {
    grep -E '^[0-9]+ states generated|is violated|was violated|were violated|No error has been found|^Finished in' "$1" | tr '\n' ' '
}

fail() {
    printf 'FAIL  %s/%s expected %s: %s\n' "$1" "$2" "$3" "$(summary "$(log_of "$2")")"
    tail -n 40 "$(log_of "$2")"
}

check_pass() {
    tlc "$root/$1" "$1" "$2"
    log=$(log_of "$2")
    if grep -q 'No error has been found' "$log"; then
        printf 'ok    %s/%s: %s\n' "$1" "$2" "$(summary "$log")"
    else
        fail "$1" "$2" pass
    fi
}

check_violation() {
    tlc "$root/$1" "$1" "$2" -Xmx1g -XX:TieredStopAtLevel=1
    log=$(log_of "$2")
    if grep -qE 'is violated|was violated|were violated' "$log"; then
        printf 'ok    %s/%s (expected violation): %s\n' "$1" "$2" "$(summary "$log")"
    else
        fail "$1" "$2" violation
    fi
}

passing_runs() {
    for spec in "$@"; do
        if [ ! -f "$root/$spec/$spec.tla" ] || [ ! -f "$root/$spec/$spec.cfg" ]; then
            printf 'FAIL  %s: missing %s.tla or %s.cfg\n' "$spec" "$spec" "$spec"
            continue
        fi
        check_pass "$spec" "$spec.cfg"
        for cfg in "$root/$spec/$spec"_*_fixed.cfg; do
            [ ! -f "$cfg" ] || check_pass "$spec" "$(basename "$cfg")"
        done
    done
}

violating_runs() {
    workers=1
    for spec in "$@"; do
        for cfg in "$root/$spec/$spec"*_current.cfg; do
            [ ! -f "$cfg" ] || check_violation "$spec" "$(basename "$cfg")"
        done
    done
}

if [ "$#" -eq 0 ]; then
    for dir in "$root"/*/; do
        name=$(basename "$dir")
        case $name in
            lib | smoke) ;;
            *) set -- "$@" "$name" ;;
        esac
    done
fi

violating_runs "$@" >"$scratch/violating" &
passing_runs "$@" >"$scratch/passing"
wait "$!"
cat "$scratch/passing" "$scratch/violating"

passed=$(cat "$scratch/passing" "$scratch/violating" | grep -c '^ok    ' || true)
[ -z "${BAUKIT_GATE_COUNTS:-}" ] || echo "checked $passed TLC runs" >>"$BAUKIT_GATE_COUNTS"
! grep -q '^FAIL  ' "$scratch/passing" "$scratch/violating"
