#!/usr/bin/env bash
# Runs the flows of one Android run on two engines: those with the tag google-only on Google's
# emulator, the others on the engine of the run. run-maestro.sh starts it with both lists, and it
# starts run-maestro.sh once per engine.
#
# Usage: run-maestro-split.sh ENGINE [FLOW...] -- GOOGLE_ONLY_FLOW...
set -euo pipefail

google=google
emulators_for_tagged_flows=1
scripts="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
mobile_dir="$(cd "$scripts/../.." && pwd)"
state_dir="${BAUKIT_QA_STATE_DIR:-$mobile_dir/.qa}"
android="$scripts/android.sh"
debug_dir="$mobile_dir/maestro-debug"
split_dir="$debug_dir/split"
engine="${1:?engine}"
shift
flows=()
while (($# > 0)) && [[ "$1" != -- ]]; do
  flows+=("$1")
  shift
done
google_flows=("${@:2}")
[[ -n "${google_flows[*]}" ]] || { echo "usage: $0 ENGINE [FLOW...] -- GOOGLE_ONLY_FLOW..." >&2; exit 2; }

on_google() { BAUKIT_QA_ANDROID_ENGINE="$google" "$@"; }

prepare_google() {
  export BAUKIT_QA_ANDROID_EMULATORS="$emulators_for_tagged_flows" BAUKIT_QA_SKIP_BUILD=1
  if ! bash "$android" serial >/dev/null 2>&1; then
    bash "$android" boot || return
  fi
  bash "$android" install
}

run_part() {
  export BAUKIT_QA_ANDROID_ENGINE="$1" BAUKIT_QA_SPLIT_RESULTS="$work/$1.results"
  if [[ "$1" == "$google" ]]; then prepare_google || exit; fi
  exec bash "$scripts/run-maestro.sh" android
}

prefix_lines_until_closed() {
  local line
  trap '' HUP INT TERM
  while IFS= read -r line || [[ -n "$line" ]]; do printf '[%s] %s\n' "$1" "$line"; done
}

record_part() {
  local status=0
  (run_part "$1") || status=$?
  echo "$status" >"$work/$1.status"
}

start_part() {
  set -m
  record_part "$1" </dev/null 2>&1 | prefix_lines_until_closed "$1" &
  parts+=("$!")
  set +m
}

await_parts() {
  local part
  for part in "${parts[@]}"; do wait "$part" || true; done
  parts=()
}

stop_parts() {
  local group
  trap '' HUP INT TERM
  for group in $(jobs -p); do kill -TERM -- "-$group" 2>/dev/null || true; done
  await_parts
  exit "$1"
}

run_parts() {
  local reasons
  if [[ -z "${flows[*]}" ]]; then
    start_part "$google"
  elif reasons="$(on_google bash "$android" capacity)"; then
    echo "qa: the host has spare capacity, so $engine and $google run side by side"
    start_part "$engine"
    start_part "$google"
  else
    echo "qa: the host has no spare capacity ($reasons), so $google starts after $engine"
    start_part "$engine"
    await_parts
    start_part "$google"
  fi
  await_parts
}

flow_result() {
  awk -F '\t' -v flow="$2" '
    $2 == flow { ran = 1; if ($1 != 0) status = $1 }
    END { print (!ran ? "did not run" : status ? "failed with exit " status : "passed") }
  ' "$work/$1.results"
}

summarize_part() {
  local name="$1" flow result status=1 flows_passed=1
  shift
  touch "$work/$name.results"
  [[ ! -s "$work/$name.status" ]] || status="$(<"$work/$name.status")"
  for flow in "$@"; do
    result="$(flow_result "$name" "$flow")"
    echo "qa: $flow on $name: $result"
    [[ "$result" == passed ]] || flows_passed=0
  done
  if ((flows_passed && status != 0)); then
    echo "qa: every flow on $name passed, but its run failed with exit $status; the lines with [$name] say why"
  fi
  ((flows_passed || status != 0)) || status=1
  return "$status"
}

summarize() {
  local status=0 google_status=0
  echo "qa: summary of both Android engines"
  [[ -z "${flows[*]}" ]] || summarize_part "$engine" "${flows[@]}" || status=$?
  summarize_part "$google" "${google_flows[@]}" || google_status=$?
  ((status != 0)) || status=$google_status
  return "$status"
}

report() {
  local directory
  for directory in "$debug_dir" "${BAUKIT_GATE_TEST_REPORT_DIR:-}"; do
    [[ -n "$directory" ]] || continue
    mkdir -p "$directory"
    cp "$work/$1" "$directory/$1"
  done
}

print_summary() {
  local status=0
  summarize >"$work/maestro-summary.txt" || status=$?
  report maestro-summary.txt
  cat "$work/maestro-summary.txt"
  return "$status"
}

parts=()
unset ANDROID_ENGINE
work="$(mktemp -d "$state_dir/split.XXXXXX")"
remove_work() {
  trap '' HUP INT TERM
  rm -rf "$work"
}
trap remove_work EXIT
trap 'stop_parts 129' HUP
trap 'stop_parts 130' INT
trap 'stop_parts 143' TERM
rm -rf "$split_dir"
{
  [[ -z "${flows[*]}" ]] || bash "$android" version
  on_google bash "$android" version
} >"$work/android-engine.txt"
cat "$work/android-engine.txt"
report android-engine.txt
run_parts
print_summary
