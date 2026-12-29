#!/bin/sh
# Usage: sh scripts/fuzz.sh [--corpus-only] [target[,target...]|all] [seconds]
# Runs each cargo-fuzz target in rust/fuzz and fails on any crash.
# A target runs for its `<target> <seconds>` line in rust/fuzz/budgets.txt, else DEFAULT_SECONDS.
# An explicit seconds argument applies to every target instead.
# With --corpus-only (or BAUKIT_FUZZ_MODE=corpus), each target replays its saved corpus with
# -runs=0, or runs one smoke iteration (-runs=1) when its corpus is empty.
# BAUKIT_FUZZ_JOBS (default BAUKIT_GATE_WORKERS, else 1) targets run at once, each on one core,
# pulling dynamically from a shared work queue.
# BAUKIT_FUZZ_CORPUS_DIR keeps the inputs a run discovers there (one subdirectory per target)
# instead of a throwaway directory, so a scheduled run can cache and grow its corpus.
# Each target's seconds go to stdout and, under the gate, to $BAUKIT_GATE_LOG_DIR/timings.txt as `fuzz:<target> <seconds>`.
set -eu

DEFAULT_SECONDS=30
# A nightly without a date broke a dependency overnight: https://github.com/rust-lang/rust/issues/168350
toolchain=nightly-2026-12-28
mode=${BAUKIT_FUZZ_MODE:-timed}
target=''
override=''
jobs=${BAUKIT_FUZZ_JOBS:-${BAUKIT_GATE_WORKERS:-1}}

while [ "$#" -gt 0 ]; do
  case $1 in
    --corpus-only)
      mode=corpus
      shift
      ;;
    --)
      shift
      break
      ;;
    -*)
      echo "fuzz.sh: unknown option '$1'" >&2
      exit 2
      ;;
    *)
      if [ -z "$target" ]; then
        target=$1
      elif [ -z "$override" ]; then
        override=$1
      else
        echo "fuzz.sh: unexpected extra argument '$1'" >&2
        exit 2
      fi
      shift
      ;;
  esac
done

while [ "$#" -gt 0 ]; do
  if [ -z "$target" ]; then
    target=$1
  elif [ -z "$override" ]; then
    override=$1
  else
    echo "fuzz.sh: unexpected extra argument '$1'" >&2
    exit 2
  fi
  shift
done

target=${target:-all}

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

case $mode in
  timed | corpus) ;;
  *)
    echo "fuzz.sh: BAUKIT_FUZZ_MODE must be 'timed' or 'corpus', got '$mode'" >&2
    exit 2
    ;;
esac

if [ "$mode" = corpus ] && [ -n "$override" ]; then
  echo "fuzz.sh: --corpus-only cannot be combined with a seconds budget" >&2
  exit 2
fi

[ -z "$override" ] || require_positive_integer seconds "$override"
require_positive_integer BAUKIT_FUZZ_JOBS "$jobs"

cd "$fuzz_dir"

# cargo-fuzz defaults --target to the triple it was built for; prebuilt binaries are musl.
rustc "+$toolchain" -vV >/dev/null 2>&1 || rustup toolchain install "$toolchain" --profile minimal
host=$(rustc "+$toolchain" -vV | sed -n 's/^host: //p')

budgets="$fuzz_dir/budgets.txt"
known=$(cargo "+$toolchain" fuzz list)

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

has_corpus_files() {
  [ -d "$1" ] && [ -n "$(find "$1" -type f 2>/dev/null | head -n 1)" ]
}

check_budgets

if [ "$target" = all ]; then
  targets=$known
else
  targets=$(printf '%s\n' "$target" | tr ',' ' ')
  for name in $targets; do
    if ! printf '%s\n' "$known" | grep -qx -- "$name"; then
      echo "fuzz.sh: unknown target '$name'" >&2
      exit 2
    fi
  done
fi

# cargo-fuzz has no --locked, so a stale Cargo.lock fails here instead of being rewritten.
cargo "+$toolchain" metadata --locked --format-version 1 >/dev/null
cargo "+$toolchain" fuzz build --target "$host"

state=$(mktemp -d)
# dash drops a signal that reaches a new child before it reset its traps, so a stop writes this file
# first and each child looks for it, see
# https://git.kernel.org/pub/scm/utils/dash/dash.git/tree/src/trap.c?h=v0.5.12#n94
stop_file=$state/stop
scratch=${BAUKIT_FUZZ_CORPUS_DIR:-$state/corpus}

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
  rm -rf "$state"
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

run_cargo_fuzz() {
  status=0
  (
    exit_if_stopping
    exec cargo "+$toolchain" fuzz run "$@"
  ) &
  wait "$!" || status=$?
  ended_pid=$!
  return "$status"
}

fuzz_target() {
  mkdir -p "corpus/$1" "artifacts/$1" "$scratch/$1" || return
  if [ "$mode" = corpus ]; then
    if has_corpus_files "corpus/$1" || has_corpus_files "$scratch/$1"; then
      runs=0
      echo "fuzz.sh: $1 corpus replay (-runs=0)"
    else
      runs=1
      echo "fuzz.sh: $1 smoke run (-runs=1, empty corpus)"
    fi
    run_cargo_fuzz --target "$host" "$1" "$scratch/$1" "corpus/$1" -- \
      -runs="$runs" \
      -artifact_prefix="artifacts/$1/" \
      -print_final_stats=1
    return
  fi
  seconds=$(budget_for "$1")
  echo "fuzz.sh: $1 for ${seconds}s"
  run_cargo_fuzz --target "$host" "$1" "$scratch/$1" "corpus/$1" -- \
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

run_one_target() {
  name=$1
  status=0
  started=$(date +%s)
  if [ "$worker_count" -eq 1 ]; then
    fuzz_target "$name" || status=$?
    report_seconds "$name" $(($(date +%s) - started))
  else
    fuzz_target "$name" >"$state/$name.log" 2>&1 || status=$?
    report_seconds "$name" $(($(date +%s) - started)) >>"$state/$name.log"
  fi
  record "$name" "$status"
}

run_worker() {
  trap - EXIT
  ended_pid=${!:-}
  trap 'trap "" HUP INT TERM; write_stop_file; stop_last_child; exit 143' HUP INT TERM
  exit_if_stopping
  for name in $targets; do
    # uutils mkdir before 0.11 (Ubuntu 26.04) can return 0 on a concurrent EEXIST;
    # noclobber uses O_EXCL directly in the shell
    # (https://github.com/uutils/coreutils/commit/bf423f388d543b9180db6b7283d82b301f138913).
    (set -o noclobber && : >"$state/claim.$name") 2>/dev/null || continue
    run_one_target "$name"
  done
}

target_count=$(printf '%s\n' "$targets" | wc -w | tr -d ' ')
worker_count=$jobs
if [ "$target_count" -gt 0 ] && [ "$worker_count" -gt "$target_count" ]; then
  worker_count=$target_count
fi

if [ "$worker_count" -le 1 ]; then
  for name in $targets; do
    run_one_target "$name"
  done
else
  # The verdict comes from the .passed markers, so a worker's own exit status is not needed.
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

if [ "$worker_count" -gt 1 ]; then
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
  echo "checked $target_count fuzz targets" >>"$BAUKIT_GATE_COUNTS"
fi
