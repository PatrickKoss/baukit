#!/bin/sh
# Usage: sh scripts/fuzz.sh [target|all] [seconds]
# Runs each cargo-fuzz target in rust/fuzz and fails on any crash.
# A target runs for its `<target> <seconds>` line in rust/fuzz/budgets.txt, else DEFAULT_SECONDS.
# An explicit seconds argument applies to every target instead.
# BAUKIT_FUZZ_JOBS (default BAUKIT_GATE_WORKERS, else 1) targets run at once, each on one core.
# BAUKIT_FUZZ_CORPUS_DIR keeps the inputs a run discovers there (one subdirectory per target)
# instead of a throwaway directory, so a scheduled run can cache and grow its corpus.
# Each target's seconds go to stdout and, under the gate, to $BAUKIT_GATE_LOG_DIR/timings.txt as `fuzz:<target> <seconds>`.
set -eu

DEFAULT_SECONDS=30
target=${1:-all}
override=${2:-}
jobs=${BAUKIT_FUZZ_JOBS:-${BAUKIT_GATE_WORKERS:-1}}

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
fuzz_dir="$root/rust/fuzz"

require_positive_integer() {
  case $2 in
    '' | *[!0-9]* | 0)
      echo "fuzz.sh: $1 must be a positive integer, got '$2'" >&2
      exit 2
      ;;
  esac
}

[ -z "$override" ] || require_positive_integer seconds "$override"
require_positive_integer BAUKIT_FUZZ_JOBS "$jobs"

cd "$fuzz_dir"

# cargo-fuzz defaults --target to the triple it was built for; prebuilt binaries are musl.
host=$(rustc +nightly -vV | sed -n 's/^host: //p')

budgets="$fuzz_dir/budgets.txt"
known=$(cargo +nightly fuzz list)

# Fails on a budget line whose target does not exist or whose seconds are not a positive integer.
check_budgets() {
  [ -f "$budgets" ] || return 0
  sed 's/#.*//' "$budgets" | while read -r name value extra; do
    [ -n "$name" ] || continue
    if ! printf '%s\n' "$known" | grep -qx -- "$name"; then
      echo "fuzz.sh: rust/fuzz/budgets.txt names unknown target '$name'" >&2
      exit 2
    fi
    require_positive_integer "budget of $name" "$value${extra:+ $extra}"
  done
}

budget_for() {
  if [ -n "$override" ]; then
    echo "$override"
    return
  fi
  value=''
  [ ! -f "$budgets" ] || value=$(sed 's/#.*//' "$budgets" | awk -v t="$1" '$1 == t { print $2 }')
  echo "${value:-$DEFAULT_SECONDS}"
}

check_budgets

if [ "$target" = all ]; then
  targets=$known
else
  targets=$target
fi

# cargo-fuzz has no --locked, so a stale Cargo.lock fails here instead of being rewritten.
cargo +nightly metadata --locked --format-version 1 >/dev/null
cargo +nightly fuzz build --target "$host"

state=$(mktemp -d)
if [ -n "${BAUKIT_FUZZ_CORPUS_DIR:-}" ]; then
  scratch=$BAUKIT_FUZZ_CORPUS_DIR
  trap 'rm -rf "$state"' EXIT
else
  scratch=$(mktemp -d)
  trap 'rm -rf "$state" "$scratch"' EXIT
fi

fuzz_target() {
  mkdir -p "corpus/$1" "artifacts/$1" "$scratch/$1" || return
  seconds=$(budget_for "$1")
  echo "fuzz.sh: $1 for ${seconds}s"
  cargo +nightly fuzz run --target "$host" "$1" "$scratch/$1" "corpus/$1" -- \
    -max_total_time="$seconds" \
    -artifact_prefix="artifacts/$1/" \
    -print_final_stats=1
}

# One short append is atomic, so parallel workers and the gate can share timings.txt.
report_seconds() {
  echo "fuzz.sh: $1 took $2 s"
  if [ -n "${BAUKIT_GATE_LOG_DIR:-}" ]; then
    echo "fuzz:$1 $2" >>"$BAUKIT_GATE_LOG_DIR/timings.txt"
  fi
}

record() {
  if [ "$2" -eq 0 ]; then
    : >"$state/$1.passed"
  fi
}

# Worker $1 of $jobs runs every target whose position modulo $jobs is $1.
run_worker() {
  position=0
  for name in $targets; do
    position=$((position + 1))
    [ $((position % jobs)) -eq "$1" ] || continue
    status=0
    started=$(date +%s)
    if [ "$jobs" -eq 1 ]; then
      fuzz_target "$name" || status=$?
      report_seconds "$name" $(($(date +%s) - started))
    else
      fuzz_target "$name" >"$state/$name.log" 2>&1 || status=$?
      report_seconds "$name" $(($(date +%s) - started)) >>"$state/$name.log"
    fi
    record "$name" "$status"
  done
}

# The verdict comes from the .passed markers, so a worker's own exit status is not needed.
pids=''
worker=0
while [ "$worker" -lt "$jobs" ]; do
  run_worker "$worker" &
  pids="$pids $!"
  worker=$((worker + 1))
done
for pid in $pids; do
  wait "$pid" || true
done

if [ "$jobs" -gt 1 ]; then
  for name in $targets; do
    [ ! -e "$state/$name.log" ] || cat "$state/$name.log"
  done
fi

failed=''
for name in $targets; do
  [ -e "$state/$name.passed" ] || failed="$failed $name"
done

if [ -n "$failed" ]; then
  echo "fuzz.sh: crashes in:$failed (inputs under rust/fuzz/artifacts/)" >&2
  exit 1
fi
echo "fuzz.sh: no crashes"
if [ -n "${BAUKIT_GATE_COUNTS:-}" ]; then
  target_count=$(printf '%s\n' "$targets" | wc -w)
  echo "checked $target_count fuzz targets" >>"$BAUKIT_GATE_COUNTS"
fi
