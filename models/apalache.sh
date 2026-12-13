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
# Usage: models/apalache.sh [Name ...]
set -eu

root=$(cd "$(dirname "$0")" && pwd)
jar=${APALACHE_JAR:-$root/../.tools/bin/apalache}
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT INT TERM
failures=0
passed=0
violation_exit=12

apalache() {
    dir=$1
    spec=$2
    log=$3
    shift 3
    status=0
    (
        cd "$dir"
        java -Xmx"${APALACHE_HEAP:-4g}" -jar "$jar" check --out-dir="$scratch/out" --cinit=CInit "$@" "$spec.tla"
    ) >"$log" 2>&1 || status=$?
    return "$status"
}

check() {
    dir=$1
    spec=$2
    label=$3
    expect=$4
    shift 4
    log="$scratch/$spec-$label.log"
    status=0
    apalache "$dir" "$spec" "$log" "$@" || status=$?
    took=$(grep -o 'Total time: [0-9.]* sec' "$log" | tail -n 1)
    if [ "$expect" = pass ] && [ "$status" -eq 0 ]; then
        printf 'ok    %s %s: %s\n' "$spec" "$label" "$took"
        passed=$((passed + 1))
    elif [ "$expect" = violation ] && [ "$status" -eq "$violation_exit" ]; then
        printf 'ok    %s %s (expected counterexample): %s\n' "$spec" "$label" "$took"
        passed=$((passed + 1))
    else
        printf 'FAIL  %s %s expected %s, apalache exited %s\n' "$spec" "$label" "$expect" "$status"
        grep -vE 'holds|^WARNING' "$log" | tail -n 40
        failures=$((failures + 1))
    fi
}

defines() {
    grep -q "^$2 ==" "$1"
}

check_model() {
    spec=$1
    dir="$root/$spec"
    file="$dir/$spec.tla"
    if [ ! -f "$file" ] || ! defines "$file" IndInv; then
        printf 'FAIL  %s: %s defines no IndInv\n' "$spec" "$file"
        failures=$((failures + 1))
        return
    fi
    check "$dir" "$spec" initiation pass --init=Init --inv=IndInv --length=0
    check "$dir" "$spec" consecution pass --init=IndInit --next=Next --inv=IndInv --length=1
    check "$dir" "$spec" safety pass --init=IndInit --inv=Safety --length=0
    check "$dir" "$spec" non-empty violation --init=IndInit --inv=IndInitIsEmpty --length=0
    if defines "$file" IndInvWeakened; then
        check "$dir" "$spec" weakened violation \
            --init=IndInitWeakened --next=Next --inv=IndInvWeakened --length=1
    fi
}

if [ "$#" -eq 0 ]; then
    for dir in "$root"/*/; do
        name=$(basename "$dir")
        if [ -f "$dir/$name.tla" ] && defines "$dir/$name.tla" IndInv; then
            check_model "$name"
        fi
    done
else
    for spec in "$@"; do
        check_model "$spec"
    done
fi

[ -z "${BAUKIT_GATE_COUNTS:-}" ] || echo "checked $passed Apalache proofs" >>"$BAUKIT_GATE_COUNTS"
[ "$failures" -eq 0 ]
