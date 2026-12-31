#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
mobile_dir="$root/mobile"
platform="${1:-}"
android_engine=""
google_only_tag=google-only
google_shard_in_split=1
engine_tags=()
first_shard=0
split_results="${BAUKIT_QA_SPLIT_RESULTS:-}"
state_dir="${BAUKIT_QA_STATE_DIR:-$mobile_dir/.qa}"
api_port="${BAUKIT_QA_API_PORT:-{{ context.qa_ports.api }}}"
{% if context.auth_enabled %}keycloak_port="${BAUKIT_QA_KEYCLOAK_PORT:-{{ context.qa_ports.keycloak }}}"
{% endif %}android="$mobile_dir/scripts/qa/android.sh"
[[ "$platform" != ios ]] || command -v maestro >/dev/null || {
  echo "qa: Maestro is required; install it from https://docs.maestro.dev/getting-started/installing-maestro" >&2
  exit 1
}
[[ -d "$mobile_dir/.maestro" ]] || { echo "qa: mobile/.maestro is missing" >&2; exit 1; }
qa_maestro_args=()
qa_maestro_shards=()
qa_maestro_left_out=()
qa_maestro_env() { :; }
qa_maestro_flows() { :; }
qa_warm_keyboard() { bash "$android" keyboard "$1"; }
qa_ios_bundle_id="${BAUKIT_QA_IOS_BUNDLE_ID:-dev.baukit.{{ context.app_name }}}"
qa_app_id="${BAUKIT_QA_APP_ID:-dev.baukit.{{ context.app_crate }}}"
local_hooks="$mobile_dir/scripts/qa/local.sh"
# shellcheck source=/dev/null
[[ ! -f "$local_hooks" ]] || source "$local_hooks"
report_format=""
report_output=""
for arg in "${qa_maestro_args[@]}"; do
  case "$arg" in
    --format | --format=*) report_format="$arg" ;;
    --output | --output=*) report_output="$arg" ;;
  esac
done
[[ -z "$report_format" || -n "$report_output" ]] || {
  echo "qa: qa_maestro_args sets --format without --output, so every flow would overwrite the report of the flow before; add --output FILE" >&2
  exit 2
}
export BAUKIT_QA_API_PORT="$api_port"
{% if context.auth_enabled %}export BAUKIT_QA_KEYCLOAK_PORT="$keycloak_port"
{% endif %}export MAESTRO_CLI_NO_ANALYTICS=1
export JAVA_TOOL_OPTIONS="${JAVA_TOOL_OPTIONS:+$JAVA_TOOL_OPTIONS }-Xmx768m -XX:ActiveProcessorCount=2"
case "$platform" in
  android)
    app_id="$qa_app_id"
    debug_dir="$mobile_dir/maestro-debug"
    BAUKIT_QA_ANDROID_ENGINE="$(bash "$android" engine)"
    export BAUKIT_QA_ANDROID_ENGINE
    android_engine="$(bash "$android" version)"
    echo "$android_engine"
    if [[ -n "$split_results" ]]; then
      debug_dir="$debug_dir/split/$BAUKIT_QA_ANDROID_ENGINE"
      if [[ "$BAUKIT_QA_ANDROID_ENGINE" == google ]]; then
        engine_tags=(--include-tags "$google_only_tag")
        first_shard=$google_shard_in_split
      else
        engine_tags=(--exclude-tags "$google_only_tag")
      fi
    fi
    ;;
  ios)
    state_file="$state_dir/ios-udid"
    app_id="$qa_ios_bundle_id"
    debug_dir="$mobile_dir/maestro-debug-ios"
    ;;
  *)
    echo "usage: $0 [android|ios]" >&2
    exit 2
    ;;
esac

stall_seconds="${BAUKIT_QA_MAESTRO_STALL_SECONDS:-300}"
[[ "$stall_seconds" =~ ^[1-9][0-9]*$ ]] || {
  echo "qa: BAUKIT_QA_MAESTRO_STALL_SECONDS must be a positive integer" >&2
  exit 2
}
if [[ "$platform" == ios ]]; then
  # Maestro gives its driver 2 minutes, and a hosted Mac has needed more. This is 90 percent of the
  # stall window in milliseconds, so Maestro names a dead driver before the stall check stops it.
  export MAESTRO_DRIVER_STARTUP_TIMEOUT="${MAESTRO_DRIVER_STARTUP_TIMEOUT:-$((stall_seconds * 900))}"
fi
# Covers the last hierarchy poll of a timed-out wait and the poll interval; the longest gap
# between two Maestro log lines at host load 15 to 30 was 7 s.
declared_wait_margin_seconds=60
detach_grace_seconds="${BAUKIT_QA_DETACH_GRACE_SECONDS:-30}"
foreign_unready_status=3
stalled_status=124
no_tagged_flow_status=1
[[ "$detach_grace_seconds" =~ ^[0-9]+$ ]] || {
  echo "qa: BAUKIT_QA_DETACH_GRACE_SECONDS must be a non-negative integer" >&2
  exit 2
}
deadline_seconds="${BAUKIT_QA_MAESTRO_DEADLINE_SECONDS:-}"
[[ -z "$deadline_seconds" || "$deadline_seconds" =~ ^[1-9][0-9]*$ ]] || {
  echo "qa: BAUKIT_QA_MAESTRO_DEADLINE_SECONDS must be a positive integer" >&2
  exit 2
}
{% if context.auth_enabled %}qa_session_bootstrap="${BAUKIT_QA_SESSION_BOOTSTRAP:-1}"
[[ "$qa_session_bootstrap" =~ ^[01]$ ]] || {
  echo "qa: BAUKIT_QA_SESSION_BOOTSTRAP must be 0 or 1" >&2
  exit 2
}
qa_session_source=none
{% endif %}qa_bootstrap_args=()

if [[ "$platform" == android ]]; then
  running_devices="$(bash "$android" devices)"
  mapfile -t devices <<<"$running_devices"
else
  [[ -f "$state_file" ]] || { echo "qa: no live ios QA environment; start it first" >&2; exit 1; }
  devices=("$(grep -m1 -v '^$' "$state_file" || true)")
  [[ -n "${devices[0]}" ]] || { echo "qa: $state_file names no device" >&2; exit 1; }
fi
cd "$mobile_dir"

count() { echo "$#"; }

# Maestro 2.8.0 ignores --include-tags and --exclude-tags for a single flow file.
filter_flows() { python3 "$mobile_dir/scripts/qa/maestro-tags.py" "$@"; }

select_tagged_flows() {
  local selected
  local -a admitted
  selected="$(filter_flows "$@" -- "${qa_maestro_args[@]}")" || return
  [[ -n "${engine_tags[*]:-}" ]] || { echo "$selected"; return 0; }
  mapfile -t admitted <<<"$selected"
  filter_flows "${admitted[@]}" -- "${engine_tags[@]}"
}

hooked_flows() {
  local index
  for index in "${!devices[@]}"; do qa_maestro_flows "$index" "$(count "${devices[@]}")"; done
}

# Maestro applies the tags to the flows of a folder, but not to a shard that is one file.
shard_flows() {
  local shard shard_count device_count
  shard_count="$(count "${qa_maestro_shards[@]}")"
  device_count="$(count "${devices[@]}")"
  if ((shard_count > device_count)); then
    echo "qa: $shard_count Maestro shards but only $device_count devices" >&2
    return 1
  fi
  for shard in "${qa_maestro_shards[@]}"; do
    if [[ -d "$shard" ]]; then select_tagged_flows "$shard" || return; else echo "$shard"; fi
  done
}

planned_flows() {
  if [[ -n "${hooked[*]:-}" ]]; then
    [[ -z "${qa_maestro_shards[*]:-}" ]] || {
      echo "qa: set qa_maestro_flows or qa_maestro_shards, not both" >&2
      return 1
    }
    select_tagged_flows "${hooked[@]}"
  elif [[ -n "${qa_maestro_shards[*]:-}" ]]; then
    shard_flows
  else
    select_tagged_flows "${flows[@]}"
  fi
}

check_left_out_flows() {
  local -a running options=()
  [[ -z "$split_results" ]] || return 0
  mapfile -t running <<<"$1"
  [[ "${BAUKIT_QA_MAESTRO_PARTIAL:-0}" != 1 || -n "${BAUKIT_GATE_STEP:-}" ]] || options=(--partial)
  python3 "$mobile_dir/scripts/qa/maestro-left-out.py" "${options[@]}" "${running[@]}" -- "${qa_maestro_left_out[@]}"
}

split_over_engines() {
  local tagged untagged="" status=0
  local -a google_flows other_flows=()
  [[ "$platform" == android && "$BAUKIT_QA_ANDROID_ENGINE" != google && -z "$split_results" ]] || return 0
  tagged="$(filter_flows "$@" -- --include-tags "$google_only_tag" 2>/dev/null)" || status=$?
  ((status != no_tagged_flow_status)) || return 0
  ((status == 0)) || { filter_flows "$@" -- --include-tags "$google_only_tag" >/dev/null; exit "$status"; }
  [[ -z "${qa_maestro_shards[*]:-}" ]] || {
    echo "qa: qa_maestro_shards cannot run flows with the tag $google_only_tag beside $BAUKIT_QA_ANDROID_ENGINE; name the flows in qa_maestro_flows" >&2
    exit 2
  }
  untagged="$(filter_flows "$@" -- --exclude-tags "$google_only_tag" 2>/dev/null)" || true
  mapfile -t google_flows <<<"$tagged"
  [[ -z "$untagged" ]] || mapfile -t other_flows <<<"$untagged"
  exec bash "$mobile_dir/scripts/qa/run-maestro-split.sh" \
    "$BAUKIT_QA_ANDROID_ENGINE" "${other_flows[@]}" -- "${google_flows[@]}"
}

mapfile -t hooked < <(hooked_flows | grep -v '^$')
mapfile -t flows < <(find .maestro -maxdepth 1 -type f \( -name '*.yaml' -o -name '*.yml' \) ! -name 'config.y*ml' | sort)
[[ -n "${flows[*]:-}" || -n "${hooked[*]:-}${qa_maestro_shards[*]:-}" ]] || {
  echo "qa: mobile/.maestro has no flows" >&2
  exit 1
}
planned="$(planned_flows)" || exit
check_left_out_flows "$planned" || exit
mapfile -t planned_list <<<"$planned"
split_over_engines "${planned_list[@]}"

evidence_dir=""
logcat_start_seconds=10
maestro_stop_seconds=10
ios_run_started="$state_dir/ios-run-started"
ios_crash_reports="$HOME/Library/Logs/DiagnosticReports"
# macOS writes a crash report after the app has exited.
ios_crash_report_seconds="${BAUKIT_QA_IOS_CRASH_REPORT_SECONDS:-45}"
ios_log_seconds="${BAUKIT_QA_IOS_LOG_SECONDS:-120}"

fail_device() {
  mark_device_failed "$1"
  return "$2"
}

mark_device_failed() { [[ -z "$evidence_dir" ]] || : > "$evidence_dir/$1.failed"; }

start_device_evidence() {
  local device
  if [[ "$platform" == ios ]]; then
    : > "$ios_run_started"
    return 0
  fi
  evidence_dir="$(mktemp -d "$state_dir/logcat.XXXXXX")"
  for device in "${devices[@]}"; do
    bash "$android" open-log "$device" > "$evidence_dir/$device.chrome" || true
    : > "$evidence_dir/$device.logcat"
    bash "$android" follow-log "$device" >> "$evidence_dir/$device.logcat" 2>&1 &
    await_logcat "$device" "$!"
    bash "$android" processes "$device" "$app_id" > "$evidence_dir/$device.pids" || true
  done
}

await_logcat() {
  local deadline=$((SECONDS + logcat_start_seconds))
  until [[ -s "$evidence_dir/$1.logcat" ]] || ((SECONDS >= deadline)) || ! kill -0 "$2" 2>/dev/null; do sleep 0.1; done
}

mark_devices_used() {
  local device
  [[ -n "$evidence_dir" ]] || return 0
  for device in "$@"; do : > "$evidence_dir/$device.used"; done
}

check_app_logs() {
  local device status=0
  local -a running
  for device in "${devices[@]}"; do
    [[ -f "$evidence_dir/$device.used" ]] || continue
    read -ra running < "$evidence_dir/$device.pids" || true
    bash "$android" check-log "$device" "$evidence_dir/$device.logcat" "$app_id" "${running[@]}" && continue
    mark_device_failed "$device"
    status=1
  done
  return "$status"
}

finish_device_evidence() {
  local status="$1" device
  [[ -n "$evidence_dir" ]] || return "$status"
  if ((status != 0)) && [[ -z "$(find "$evidence_dir" -name '*.failed' -print -quit)" ]]; then
    for device in "${devices[@]}"; do mark_device_failed "$device"; done
  fi
  check_app_logs || ((status != 0)) || status=1
  for device in "${devices[@]}"; do
    [[ ! -f "$evidence_dir/$device.failed" ]] || {
      mkdir -p "$debug_dir"
      mv "$evidence_dir/$device.logcat" "$debug_dir/logcat-$device.txt"
      mv "$evidence_dir/$device.chrome" "$debug_dir/chrome-version-$device.txt"
      echo "qa: kept $debug_dir/logcat-$device.txt" >&2
    }
  done
  rm -rf "$evidence_dir"
  evidence_dir=""
  return "$status"
}

check_ios_crashes() {
  [[ "$platform" == ios ]] || return 0
  sleep "$ios_crash_report_seconds"
  python3 "$mobile_dir/scripts/qa/ios-app-crashes.py" \
    "$ios_crash_reports" "$app_id" "${devices[0]}" "$ios_run_started" "$debug_dir"
}

# The process that writes the log is in the group too, and it ends after Maestro's last line.
await_maestro_group() {
  local deadline=$((SECONDS + maestro_stop_seconds))
  while kill -0 -- "-$1" 2>/dev/null && ((SECONDS < deadline)); do sleep 0.1; done
}

stop_maestro() {
  kill -TERM -- "-$1" 2>/dev/null || true
  await_maestro_group "$1"
  kill -KILL -- "-$1" 2>/dev/null || true
  wait "$1" 2>/dev/null || true
}

# Maestro leads a process group of its own, which no signal to this script reaches.
stop_jobs() {
  local pid pids
  pids="$(jobs -p)"
  for pid in $pids; do
    kill -0 -- "-$pid" 2>/dev/null || kill "$pid" 2>/dev/null || true
  done
  for pid in $pids; do
    if kill -0 -- "-$pid" 2>/dev/null; then stop_maestro "$pid"; else wait "$pid" 2>/dev/null || true; fi
  done
}

stop_shard() {
  trap '' HUP INT TERM
  stop_jobs
  exit 143
}

run_shard() {
  trap stop_shard HUP INT TERM
  "$@"
}

finish_run() {
  local status="$1"
  trap '' HUP INT TERM
  stop_jobs
  finish_device_evidence "$status" || status=$?
  trap - EXIT HUP INT TERM
  check_ios_crashes || ((status != 0)) || status=1
  [[ -z "$android_engine" ]] || echo "$android_engine"
  exit "$status"
}

report_android_engine() {
  local directory
  [[ -n "$android_engine" ]] || return 0
  for directory in "$debug_dir" "${BAUKIT_GATE_TEST_REPORT_DIR:-}"; do
    [[ -n "$directory" ]] || continue
    [[ -z "$split_results" || "$directory" == "$debug_dir" ]] || continue
    mkdir -p "$directory"
    echo "$android_engine" >"$directory/android-engine.txt"
  done
}

warm_keyboards() {
  local device
  [[ "$platform" == android ]] || return 0
  for device in "${devices[@]}"; do
    qa_warm_keyboard "$device" || fail_device "$device" "$?" || return "$?"
  done
}

trap 'finish_run "$?"' EXIT
trap 'finish_run 129' HUP
trap 'finish_run 130' INT
trap 'finish_run 143' TERM
rm -f "$debug_dir"/maestro-output*.log* "$debug_dir"/shard-*/maestro-output*.log*
[[ -n "$split_results" ]] || rm -rf "$debug_dir/split" "$debug_dir/maestro-summary.txt"
report_android_engine
start_device_evidence
warm_keyboards

declare -A detached_since=()

all_attached() {
  local message="$1"
  shift
  local index device
  for index in "$@"; do
    device="$index"
    if bash "$android" attached "$device"; then
      detached_since["$device"]=""
      continue
    fi
    [[ -n "${detached_since[$device]:-}" ]] || detached_since["$device"]=$SECONDS
    if ((SECONDS - detached_since["$device"] >= detach_grace_seconds)); then
      echo "qa: emulator $device died $message; adb has not listed it as a device for $detach_grace_seconds s" >&2
      return 1
    fi
  done
}

await_maestro_devices() {
  local label="$1" status=0
  shift
  [[ "$platform" == android ]] || return 0
  bash "$android" await "$detach_grace_seconds" "$@" || status=$?
  ((status != 0)) || return 0
  if ((status == foreign_unready_status)); then
    echo "qa: $label did not start; adb is not ready for Maestro" >&2
  else
    echo "qa: emulator $(IFS=,; printf '%s' "$*") died before $label" >&2
  fi
  return 1
}

report_unready_devices() {
  [[ "$platform" == android ]] || return 0
  bash "$android" unready "$@"
}

prepare_flow_device() {
  local device="$1" flow="$2"
  if [[ "$platform" == android ]]; then
    await_maestro_devices "$flow" "$device" || return 1
    bash "$android" connect "$device" || return 1
  fi
{% if context.auth_enabled %}  renew_qa_session_bootstrap "$flow"
{% endif %}}

progress() {
  { wc -c < "$maestro_log"; find "$debug_dir" -type f ! -name 'maestro-output-*' -exec ls -ln {} + 2>/dev/null; } | cksum
}

stall_window() {
  local label="$1" declared milliseconds where seconds window
  shift
  declared="$(python3 "$mobile_dir/scripts/qa/maestro-waits.py" "$@")" || return "$?"
  milliseconds="${declared%%$'\t'*}"
  where="${declared#*$'\t'}"
  seconds=$(((milliseconds + 999) / 1000))
  window=$((seconds + declared_wait_margin_seconds))
  if ((milliseconds == 0 || window <= stall_seconds)); then
    echo "$stall_seconds"
    return 0
  fi
  echo "qa: $where may wait $seconds s, so $label gets a $window s stall window instead of $stall_seconds s" >&2
  echo "$window"
}

# A signal ends this wait at once. It would have to wait for a sleep in the foreground.
pause() {
  sleep "$1" &
  wait "$!" || true
}

flow_log() {
  local name="${1%/}" log number=1
  name="${name#"$mobile_dir"/}"
  name="${name#.maestro/}"
  name="${name%.y*ml}"
  name="${name//[^A-Za-z0-9._-]/_}"
  log="$debug_dir/maestro-output-$name.log"
  while [[ -e "$log" ]]; do
    number=$((number + 1))
    log="$debug_dir/maestro-output-$name-$number.log"
  done
  echo "$log"
}

flow_report() {
  local file="${1##*/}" name="${maestro_log##*/maestro-output-}" stem
  stem="${file%.*}"
  [[ "${debug_dir##*/}" != shard-* ]] || name="${debug_dir##*/}-$name"
  echo "${1%"$file"}$stem-${name%.log}${file#"$stem"}"
}

# Maestro writes the report of one start into --output, and every flow is a start of its own.
set_maestro_command() {
  local arg report previous=""
  maestro_command=()
  for arg in "$@"; do
    report=""
    if [[ "$previous" == --output ]]; then
      report="$(flow_report "$arg")"
      maestro_command+=("$report")
    elif [[ "$arg" == --output=* ]]; then
      report="$(flow_report "${arg#--output=}")"
      maestro_command+=("--output=$report")
    else
      maestro_command+=("$arg")
    fi
    [[ -z "$report" ]] || rm -f "$report"
    previous="$arg"
  done
}

# Has to outlive the TERM for its group, or Maestro gets a SIGPIPE while it closes its session.
# So Maestro starts only after this process ignores the signal.
log_output() {
  trap '' TERM
  : > "$maestro_log.ready"
  tee -a "$maestro_log" | show_output "$1"
}

show_output() {
  local line
  (($(count "${devices[@]}") > 1)) || exec cat
  while IFS= read -r line || [[ -n "$line" ]]; do printf '[%s] %s\n' "$1" "$line"; done
}

start_maestro() {
  exec > >(log_output "$1") 2>&1
  until [[ -e "$maestro_log.ready" ]]; do sleep 0.01; done
  rm -f "$maestro_log.ready"
  exec "${maestro_command[@]}"
}

# An uncaught error skips the exitProcess that ends Maestro, and a scheduler thread keeps it alive:
# https://github.com/mobile-dev-inc/Maestro/blob/cli-2.14.0/maestro-cli/src/main/java/maestro/cli/App.kt
main_thread_died() { grep -qF 'Exception in thread "main"' "$maestro_log"; }

run_maestro_once() {
  local label="$1" check="$2" window="$3" last="" now since=$SECONDS started=$SECONDS pid status=0
  local -a targets
  IFS=, read -ra targets <<<"$4"
  : > "$maestro_log"
  await_maestro_devices "$label" "${targets[@]}" || return 1
  mark_devices_used "${targets[@]}"
  set -m
  start_maestro "$4" &
  pid=$!
  set +m
  while kill -0 "$pid" 2>/dev/null; do
    if [[ -n "$check" ]] && ! all_attached "$check" "${targets[@]}"; then
      stop_maestro "$pid"
      return 1
    fi
    if [[ -n "$deadline_seconds" ]] && ((SECONDS - started > deadline_seconds)); then
      echo "qa: $label exceeded $deadline_seconds s; stopped it and kept $debug_dir" >&2
      stop_maestro "$pid"
      return "$stalled_status"
    fi
    if main_thread_died; then
      echo "qa: Maestro failed in $label but did not exit; stopped it" >&2
      stop_maestro "$pid"
      return 1
    fi
    now="$(progress)"
    if [[ "$now" != "$last" ]]; then
      last="$now"
      since=$SECONDS
    elif ((SECONDS - since > window)); then
      echo "qa: $label made no progress for $window s; stopped it and kept $debug_dir" >&2
      stop_maestro "$pid"
      return "$stalled_status"
    fi
    pause "${BAUKIT_QA_POLL_SECONDS:-5}"
  done
  wait "$pid" || status=$?
  ((status == 0)) || {
    await_maestro_group "$pid"
    [[ "$platform" != ios ]] || stop_maestro "$pid"
    report_unready_devices "${targets[@]}"
  }
  return "$status"
}

# Prints the foreign serial and whether a flow had started when Maestro failed to open it.
foreign_offline_at_session() {
  awk -v targets=",$1," '
    /Command failed \(host:transport:[^)]*\): device offline/ {
      serial = $0
      sub(/.*host:transport:/, "", serial)
      sub(/\).*/, "", serial)
      if (index(targets, "," serial ",")) exit 1
      print serial, (started ? "started" : "fresh")
      found = 1
      exit 0
    }
    !/^[[:space:]]*$/ && !/^Picked up JAVA_TOOL_OPTIONS/ { started = 1 }
    END { if (!found) exit 1 }
  ' "$maestro_log"
}

maestro_session() {
  local -a sessions=("$debug_dir"/.maestro/tests/*/)
  [[ ! -d "${sessions[-1]}" ]] || echo "${sessions[-1]}"
}

lost_driver() {
  local session
  session="$(maestro_session)"
  [[ -n "$session" && "$session" != "$1" ]] || return 1
  python3 "$mobile_dir/scripts/qa/maestro-dead-driver.py" "$session" || return 1
  memory_pressure -Q >&2 2>/dev/null || true
}

# An app that iOS or macOS ends leaves no crash report, only log lines that name who ended it.
show_ios_logs() {
  xcrun simctl spawn "${devices[0]}" log show --style compact --last "$1" --predicate \
    "eventMessage CONTAINS '$app_id' OR processImagePath CONTAINS '/Containers/Bundle/Application/'"
  log show --style compact --last "$1" --predicate \
    "process == 'kernel' AND eventMessage CONTAINS 'memorystatus'"
}

keep_ios_logs() {
  local kept pid deadline=$((SECONDS + ios_log_seconds))
  kept="${maestro_log%/*}/ios-log-${maestro_log##*/maestro-output-}"
  kept="${kept%.log}.txt"
  set -m
  show_ios_logs "$1" > "$kept" 2>&1 &
  pid=$!
  set +m
  while kill -0 "$pid" 2>/dev/null && ((SECONDS < deadline)); do pause 1; done
  if kill -0 "$pid" 2>/dev/null; then
    stop_maestro "$pid"
    echo "qa: stopped reading the iOS log after $ios_log_seconds s" >&2
  fi
  wait "$pid" 2>/dev/null || true
  echo "qa: kept $kept" >&2
}

# XCTest attaches to the app that runs when Maestro's driver starts. It can miss that clearState replaced
# this process, and then reports the new app as ended.
run_maestro_without_app() {
  xcrun simctl terminate "${devices[0]}" "$app_id" >/dev/null 2>&1 || true
  run_maestro_once "$@"
}

run_ios_flow() {
  local status=0 earlier state
  earlier="$(maestro_session)"
  run_maestro_without_app "$@" || status=$?
  ((status != 0)) || return 0
  state="$(lost_driver "$earlier")" || return "$status"
  case "$state" in
    fresh) echo "qa: $1 had not launched the app yet; REPEATING it once with a new driver" >&2 ;;
    started) echo "qa: $1 had run a step or launched the app, so it is not repeated" >&2 ;;
    *) echo "qa: the logs do not prove that the driver ended, so $1 is not repeated" >&2 ;;
  esac
  [[ "$state" == fresh ]] || return "$status"
  mv "$maestro_log" "$maestro_log.dead-driver"
  earlier="$(maestro_session)"
  status=0
  run_maestro_without_app "$@" || status=$?
  ((status != 0)) || return 0
  if lost_driver "$earlier" >/dev/null; then
    echo "qa: Maestro lost its driver again, so $1 failed" >&2
  fi
  return "$status"
}

run_maestro() {
  local status=0
  run_flow "$@" || status=$?
  [[ -z "$split_results" ]] || printf '%s\t%s\n' "$status" "${!#}" >>"$split_results"
  return "$status"
}

run_flow() {
  local status=0 serial state maestro_log
  local -a maestro_command
  maestro_log="$(flow_log "$1")"
  set_maestro_command "${@:5}"
  if [[ "$platform" == ios ]]; then
    local started=$SECONDS
    run_ios_flow "$@" || status=$?
    ((status == 0)) || keep_ios_logs "$((SECONDS - started + 1))"
    return "$status"
  fi
  run_maestro_once "$@" || status=$?
  ((status != 0)) || return 0
  read -r serial state < <(foreign_offline_at_session "$4") || return "$status"
  local offline="qa: foreign $serial went offline on the shared adb server while Maestro 2.8.0 listed every device"
  if [[ "$state" != fresh ]]; then
    echo "$offline; a flow had started, so $1 is not retried" >&2
    return "$status"
  fi
  echo "$offline before $1 started; retrying it once" >&2
  mv "$maestro_log" "$maestro_log.foreign-offline"
  status=0
  run_maestro_once "$@" || status=$?
  ((status != 0)) || return 0
  if read -r serial state < <(foreign_offline_at_session "$4"); then
    echo "qa: foreign $serial went offline on the shared adb server while Maestro 2.8.0 listed every device; $1 failed again" >&2
  fi
  return "$status"
}

free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()'
}

set_maestro_on() {
  if [[ "$platform" == android ]]; then
    maestro_on=(bash "$android" maestro "$1")
  else
    maestro_on=(maestro --device "$1" --driver-host-port "$(free_port)")
  fi
}

# Maestro sets MAESTRO_SHARD_ID to 1 and drops a value from --env unless it shards the run itself:
# https://github.com/mobile-dev-inc/Maestro/blob/cli-2.13.0/maestro-orchestra-models/src/main/java/maestro/orchestra/util/Env.kt
use_shard() {
  local shard=$(($1 + first_shard))
  shard_env=(--env "BAUKIT_QA_SHARD_ID=$((shard + 1))" --env "BAUKIT_QA_SHARD_INDEX=$shard")
  qa_maestro_env "$shard"
}

# Tells the gate how many flows ran. Outside a gate step it does nothing.
note_flows() { [[ -z "${BAUKIT_GATE_COUNTS:-}" ]] || echo "checked $1 Maestro flows" >>"$BAUKIT_GATE_COUNTS"; }

{% if context.auth_enabled %}prepare_qa_session_bootstrap() {
  local minted="" token="" expires_in=""
  qa_bootstrap_args=(--env "QA_SESSION_BOOTSTRAP=0")
  qa_session_source=none
  [[ "$qa_session_bootstrap" == 1 ]] || return 0
  if [[ -n "${QA_SESSION_ACCESS_TOKEN:-}" ]]; then
    qa_session_source=given
    qa_session_given_token="$QA_SESSION_ACCESS_TOKEN"
    expires_in="${QA_SESSION_EXPIRES_IN:-300}"
    if [[ "$expires_in" =~ ^[1-9][0-9]*$ ]]; then
      qa_bootstrap_args=(
        --env "QA_SESSION_BOOTSTRAP=1"
        --env "QA_SESSION_ACCESS_TOKEN=$QA_SESSION_ACCESS_TOKEN"
        --env "QA_SESSION_EXPIRES_IN=$expires_in"
      )
    fi
    return 0
  fi
  qa_session_source=minted
  qa_session_username="${BAUKIT_QA_USERNAME:-test}"
  qa_session_password="${BAUKIT_QA_PASSWORD:-development-password}"
  minted="$(python3 - "$keycloak_port" "{{ context.app_name }}" "{{ context.mobile_client_id }}" \
    "{{ context.app_name }}://{{ context.mobile_redirect_path }}" \
    "{% if context.auth_oidc %}openid profile email offline_access{% else %}openid{% endif %}" <<'PY' 2>/dev/null || true
import base64
import hashlib
import html
import http.cookiejar
import json
import os
import secrets
import sys
import urllib.parse
import urllib.request
from html.parser import HTMLParser


class LoginFormParser(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.action: str | None = None
        self.hidden: dict[str, str] = {}
        self.in_login_form = False

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        values = dict(attrs)
        if tag == "form" and (values.get("id") == "kc-form-login" or self.action is None):
            self.action = values.get("action")
            self.in_login_form = True
        elif tag == "input" and self.in_login_form and values.get("type") == "hidden":
            name = values.get("name")
            if name:
                self.hidden[name] = values.get("value") or ""

    def handle_endtag(self, tag: str) -> None:
        if tag == "form" and self.in_login_form:
            self.in_login_form = False


class CallbackCaptured(Exception):
    def __init__(self, location: str) -> None:
        super().__init__(location)
        self.location = location


class CallbackRedirectHandler(urllib.request.HTTPRedirectHandler):
    def __init__(self, redirect_uri: str) -> None:
        super().__init__()
        self.redirect = urllib.parse.urlsplit(redirect_uri)

    def capture_callback(self, location: str) -> None:
        target = urllib.parse.urlsplit(location)
        if (target.scheme, target.netloc, target.path) == (
            self.redirect.scheme,
            self.redirect.netloc,
            self.redirect.path,
        ):
            raise CallbackCaptured(location)

    def http_error_302(self, request, file_pointer, code, message, headers):
        self.capture_callback(headers.get("location") or headers.get("uri") or "")
        return super().http_error_302(request, file_pointer, code, message, headers)

    http_error_301 = http_error_303 = http_error_307 = http_error_308 = http_error_302

    def redirect_request(self, request, *response):
        *_, new_url = response
        self.capture_callback(new_url)
        return super().redirect_request(request, *response)


class LocalCookiePolicy(http.cookiejar.DefaultCookiePolicy):
    def return_ok_secure(self, cookie, request):
        return True


def main() -> int:
    port, realm, client_id, redirect_uri, scope = sys.argv[1:6]
    username = os.environ.get("BAUKIT_QA_USERNAME", "test")
    password = os.environ.get("BAUKIT_QA_PASSWORD", "development-password")
    issuer = f"http://localhost:{port}/realms/{realm}"
    client = urllib.request.build_opener(
        urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar(policy=LocalCookiePolicy())),
        CallbackRedirectHandler(redirect_uri),
    )
    with client.open(
        urllib.request.Request(
            f"{issuer}/.well-known/openid-configuration",
            headers={"Accept": "application/json"},
        ),
        timeout=5,
    ) as response:
        metadata = json.load(response)
    auth_endpoint = metadata.get("authorization_endpoint")
    token_endpoint = metadata.get("token_endpoint")
    if not isinstance(auth_endpoint, str) or not isinstance(token_endpoint, str):
        return 1
    verifier = base64.urlsafe_b64encode(secrets.token_bytes(64)).decode().rstrip("=")
    challenge = (
        base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
    )
    state = secrets.token_urlsafe(24)
    auth_url = auth_endpoint + "?" + urllib.parse.urlencode(
        {
            "client_id": client_id,
            "redirect_uri": redirect_uri,
            "response_type": "code",
            "scope": scope,
            "state": state,
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        }
    )
    with client.open(auth_url, timeout=5) as response:
        login_page = response.read().decode()
        login_page_url = response.geturl()
    form = LoginFormParser()
    form.feed(login_page)
    if not form.action:
        return 1
    fields = dict(form.hidden)
    fields.update({"username": username, "password": password, "credentialId": ""})
    try:
        client.open(
            urllib.request.Request(
                urllib.parse.urljoin(login_page_url, html.unescape(form.action)),
                data=urllib.parse.urlencode(fields).encode(),
                headers={"Content-Type": "application/x-www-form-urlencoded"},
                method="POST",
            ),
            timeout=5,
        )
    except CallbackCaptured as callback:
        callback_url = callback.location
    else:
        return 1
    params = urllib.parse.parse_qs(urllib.parse.urlsplit(callback_url).query)
    if params.get("state") != [state]:
        return 1
    code = params.get("code", [None])[0]
    if not code:
        return 1
    with client.open(
        urllib.request.Request(
            token_endpoint,
            data=urllib.parse.urlencode(
                {
                    "grant_type": "authorization_code",
                    "client_id": client_id,
                    "redirect_uri": redirect_uri,
                    "code": code,
                    "code_verifier": verifier,
                }
            ).encode(),
            headers={"Content-Type": "application/x-www-form-urlencoded"},
            method="POST",
        ),
        timeout=5,
    ) as response:
        tokens = json.load(response)
    token = tokens.get("access_token")
    if not isinstance(token, str) or not token or "\t" in token or "\n" in token:
        return 1
    raw_expires = tokens.get("expires_in", 300)
    expires_in = int(raw_expires) if isinstance(raw_expires, (int, float)) and raw_expires > 0 else 300
    print(f"{token}\t{expires_in}")
    return 0


try:
    raise SystemExit(main())
except Exception:
    raise SystemExit(1)
PY
)"
  if [[ "$minted" == *$'\t'* ]]; then
    token="${minted%%$'\t'*}"
    expires_in="${minted#*$'\t'}"
    if [[ -n "$token" && "$expires_in" =~ ^[1-9][0-9]*$ ]]; then
      qa_bootstrap_args=(
        --env "QA_SESSION_BOOTSTRAP=1"
        --env "QA_SESSION_ACCESS_TOKEN=$token"
        --env "QA_SESSION_EXPIRES_IN=$expires_in"
      )
    fi
  fi
}

seconds_since_expiry() {
  python3 -c '
import base64, binascii, json, sys, time

try:
    payload = sys.stdin.read().split(".")[1]
    claims = json.loads(base64.urlsafe_b64decode(payload + "=" * (-len(payload) % 4)))
    expired_for = int(time.time() - claims["exp"])
except (IndexError, KeyError, TypeError, ValueError, binascii.Error):
    raise SystemExit(0) from None
if expired_for >= 0:
    print(expired_for)
' <<<"$1"
}

# The app has no refresh token for this session, so every flow starts with a new access token.
renew_qa_session_bootstrap() {
  local expired_for
  case "$qa_session_source" in
    given)
      expired_for="$(seconds_since_expiry "$qa_session_given_token")" || return 1
      [[ -n "$expired_for" ]] || return 0
      echo "qa: the token in QA_SESSION_ACCESS_TOKEN expired $expired_for s ago, so the API would refuse $1 with 401; set a new one, or unset it to get a new token for every flow" >&2
      return 1
      ;;
    minted)
      BAUKIT_QA_USERNAME="$qa_session_username" BAUKIT_QA_PASSWORD="$qa_session_password" \
        prepare_qa_session_bootstrap
      [[ "${qa_bootstrap_args[*]}" == *QA_SESSION_BOOTSTRAP=1* ]] ||
        echo "qa: got no session token from Keycloak on port $keycloak_port, so $1 signs in through the login page" >&2
      ;;
  esac
}
{% endif %}
run_declared_shard() {
  local index="$1" debug_dir="$2/shard-$1" window
  use_shard "$index"
  mkdir -p "$debug_dir"
  window="$(stall_window "${qa_maestro_shards[index]}" "${qa_maestro_shards[index]}")" ||
    fail_device "${devices[index]}" "$?"
  prepare_flow_device "${devices[index]}" "${qa_maestro_shards[index]}" || fail_device "${devices[index]}" "$?"
  set_maestro_on "${devices[index]}"
  run_maestro "${qa_maestro_shards[index]}" "" "$window" "${devices[index]}" "${maestro_on[@]}" test \
    --platform "$platform" \
    --env "APP_ID=$app_id" \
    "${shard_env[@]}" \
    "${qa_bootstrap_args[@]}" \
    --debug-output "$debug_dir" \
    "${qa_maestro_args[@]}" \
    "${qa_maestro_shards[index]}" || fail_device "${devices[index]}" "$?"
}

run_declared_shards() {
  local index pid status=0 pids=()
  for index in "${!qa_maestro_shards[@]}"; do
    run_shard run_declared_shard "$index" "$debug_dir" &
    pids+=("$!")
  done
  for pid in "${pids[@]}"; do
    wait "$pid" || status=$?
  done
  note_flows "$(count "${qa_maestro_shards[@]}")"
  return "$status"
}

run_device_flows() {
  local index="$1" flow device_flows debug_dir="$2/shard-$1" window selected status=0
  mapfile -t device_flows < <(qa_maestro_flows "$index" "$(count "${devices[@]}")")
  if [[ -n "${device_flows[*]:-}" ]]; then
    selected="$(select_tagged_flows "${device_flows[@]}")" || status=$?
    if ((status == no_tagged_flow_status)); then
      echo "qa: so ${devices[index]} runs no flow" >&2
      return 0
    fi
    ((status == 0)) || fail_device "${devices[index]}" "$status"
    mapfile -t device_flows <<<"$selected"
  fi
  use_shard "$index"
  mkdir -p "$debug_dir"
  for flow in "${device_flows[@]}"; do
    window="$(stall_window "$flow" "$flow")" || fail_device "${devices[index]}" "$?"
    prepare_flow_device "${devices[index]}" "$flow" || fail_device "${devices[index]}" "$?"
    set_maestro_on "${devices[index]}"
    run_maestro "$flow" "" "$window" "${devices[index]}" "${maestro_on[@]}" test \
      --platform "$platform" \
      --env "APP_ID=$app_id" \
      "${shard_env[@]}" \
      "${qa_bootstrap_args[@]}" \
      --debug-output "$debug_dir" \
      "${qa_maestro_args[@]}" \
      "$flow" || fail_device "${devices[index]}" "$?"
  done
  [[ -z "${device_flows[*]:-}" ]] || note_flows "$(count "${device_flows[@]}")"
}

run_hooked_flows() {
  local index pid status=0 pids=()
  for index in "${!devices[@]}"; do
    run_shard run_device_flows "$index" "$debug_dir" &
    pids+=("$!")
  done
  for pid in "${pids[@]}"; do
    wait "$pid" || status=$?
  done
  return "$status"
}

{% if context.auth_enabled %}prepare_qa_session_bootstrap
{% endif %}if [[ -n "${hooked[*]:-}" ]]; then
  run_hooked_flows
  exit $?
fi
if [[ -n "${qa_maestro_shards[*]:-}" ]]; then
  run_declared_shards
  exit $?
fi
use_shard 0
mkdir -p "$debug_dir"
cd "$mobile_dir"
selected="$(select_tagged_flows "${flows[@]}")" || exit
[[ "$selected" == "$planned" ]] || check_left_out_flows "$selected" || exit
mapfile -t flows <<<"$selected"
flow_count="$(count "${flows[@]}")"
shards="$(count "${devices[@]}")"
if ((shards > flow_count)); then
  shards=$flow_count
fi
# A device keeps running its other flows after one fails but stops on a stall.
run_flows() {
  local device="$1" check="$2" debug_dir="$3"
  local flow window flow_status run_status=0
  shift 3
  for flow in "$@"; do
    window="$(stall_window "${flow#.maestro/}" "$flow")" || return
    prepare_flow_device "$device" "${flow#.maestro/}" || return 1
    set_maestro_on "$device"
    flow_status=0
    run_maestro "${flow#.maestro/}" "$check" "$window" "$device" "${maestro_on[@]}" test \
      --platform "$platform" \
      --env "APP_ID=$app_id" \
      "${shard_env[@]}" \
      "${qa_bootstrap_args[@]}" \
      --debug-output "$debug_dir" \
      "${qa_maestro_args[@]}" \
      "$flow" || flow_status=$?
    ((flow_status != stalled_status)) || return "$flow_status"
    ((run_status != 0)) || run_status=$flow_status
  done
  return "$run_status"
}

if ((shards < 2)); then
  run_status=0
  run_flows "${devices[0]}" "" "$debug_dir" "${flows[@]}" || run_status=$?
  note_flows "$(count "${flows[@]}")"
  exit "$run_status"
fi

devices=("${devices[@]:0:shards}")
device_list="$(IFS=,; printf '%s' "${devices[*]}")"
echo "qa: sharding $flow_count flows across $device_list"
note_flows "$flow_count"

run_round_robin_shard() {
  local index="$1" device="${devices[$1]}" flow_index
  local -a shard_flows=()
  for ((flow_index = index; flow_index < flow_count; flow_index += shards)); do
    shard_flows+=("${flows[flow_index]}")
  done
  use_shard "$index"
  mkdir -p "$debug_dir/shard-$index"
  run_flows "$device" "during the sharded run" "$debug_dir/shard-$index" "${shard_flows[@]}" ||
    fail_device "$device" "$?"
}

shard_pids=()
shard_status=0
for index in "${!devices[@]}"; do
  run_shard run_round_robin_shard "$index" &
  shard_pids+=("$!")
done
for pid in "${shard_pids[@]}"; do
  wait "$pid" || {
    rc=$?
    ((shard_status != 0)) || shard_status=$rc
  }
done
(exit "$shard_status")
