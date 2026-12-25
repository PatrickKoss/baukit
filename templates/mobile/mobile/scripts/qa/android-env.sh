#!/usr/bin/env bash
set -euo pipefail

export ADB_LOCAL_TRANSPORT_MAX_PORT=5699
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
state_dir="${BAUKIT_QA_STATE_DIR:-$root/mobile/.qa}"
action="${1:-start}"
sdk_root="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
if [[ -z "$sdk_root" && -f "$state_dir/android-home" ]]; then
  sdk_root="$(<"$state_dir/android-home")"
fi
avd_home="${ANDROID_AVD_HOME:-}"
if [[ -z "$avd_home" && -f "$state_dir/android-avd-home" ]]; then
  avd_home="$(<"$state_dir/android-avd-home")"
fi
avd_name="${BAUKIT_QA_ANDROID_AVD:-{{ context.app_name }}-qa}"
qa_emulator_args=()
emulator_accel="${BAUKIT_QA_ANDROID_ACCEL:-}"
qa_reverse_ports=()
qa_app_id="${BAUKIT_QA_APP_ID:-dev.baukit.{{ context.app_crate }}}"
default_apk_variant="$(python3 "$root/mobile/scripts/qa/default-build-variant.py" "$root/mobile/package.json")"
qa_apk_variant="${BAUKIT_QA_APK_VARIANT:-$default_apk_variant}"
qa_apk_path=""
api_port="${BAUKIT_QA_API_PORT:-{{ context.qa_ports.api }}}"
{% if context.auth_enabled %}keycloak_port="${BAUKIT_QA_KEYCLOAK_PORT:-{{ context.qa_ports.keycloak }}}"
{% endif %}qa_build_apk() { bash "$root/mobile/scripts/qa/build-android.sh"; }
qa_prepare_device() { prepare_device "$@"; }
local_hooks="$root/mobile/scripts/qa/local.sh"
# shellcheck source=/dev/null
[[ ! -f "$local_hooks" ]] || source "$local_hooks"
[[ "$qa_apk_variant" =~ ^(release|debug)$ ]] || { echo "qa: qa_apk_variant must be release or debug" >&2; exit 2; }
[[ -n "$qa_apk_path" ]] || qa_apk_path="$root/mobile/android/app/build/outputs/apk/$qa_apk_variant/app-$qa_apk_variant.apk"
manifest_quality() {
  python3 - "$root/baukit.toml" "$1" "$2" <<'QUALITY'
import sys, tomllib
from pathlib import Path
path = Path(sys.argv[1])
quality = tomllib.loads(path.read_text()).get("quality", {}) if path.is_file() else {}
print(quality.get(sys.argv[2], sys.argv[3]))
QUALITY
}
emulator_port="${BAUKIT_QA_ANDROID_PORT:-$(manifest_quality android_emulator_port 5556)}"
[[ "$emulator_port" =~ ^[0-9]+$ ]] || { echo "qa: Android emulator port must be a number" >&2; exit 2; }
emulator_count="${BAUKIT_QA_ANDROID_EMULATORS:-$(manifest_quality android_emulators 2)}"
[[ "$emulator_count" =~ ^[1-9][0-9]*$ ]] || { echo "qa: Android emulator count must be a positive integer" >&2; exit 2; }
# Bump when the saved quick-boot state changes; it keys the snapshot name.
snapshot_schema=2
gpu_mode="${BAUKIT_QA_ANDROID_GPU:-swiftshader_indirect}"
[[ "$gpu_mode" =~ ^[a-z_]+$ ]] || { echo "qa: BAUKIT_QA_ANDROID_GPU must be an emulator gpu mode" >&2; exit 2; }
[[ -z "$emulator_accel" || "$emulator_accel" =~ ^[a-z]+$ ]] || { echo "qa: BAUKIT_QA_ANDROID_ACCEL must be an emulator accel mode" >&2; exit 2; }
android_wifi="${BAUKIT_QA_ANDROID_WIFI:-$(manifest_quality android_wifi false)}"
case "$android_wifi" in
  true | True | 1) android_wifi=1 ;;
  false | False | 0) android_wifi=0 ;;
  *) echo "qa: quality.android_wifi must be true or false" >&2; exit 2 ;;
esac
cores_per_emulator=2
concurrent_stop_seconds=300
emulator_exited_status=1
set_serials() {
  serials=()
  for ((index = 0; index < emulator_count; index++)); do
    serials+=("emulator-$((emulator_port + 2 * index))")
  done
  serial="${serials[0]}"
}
set_serials

adb="$sdk_root/platform-tools/adb"
adb_bounded() {
  python3 "$root/mobile/scripts/qa/android-adb.py" "$adb" "$@"
}
# shellcheck source=android-broker.sh
source "$root/mobile/scripts/qa/android-broker.sh"
validate_warm_pool_settings

stop_android() {
  [[ -f "$state_dir/android-owned" ]] || return 0
  [[ -n "$sdk_root" && -f "$state_dir/android-serial" ]] || {
    echo "qa: cannot locate the owned Android emulator; ownership state was kept" >&2
    return 1
  }
  local owned_serial status=0
  while IFS= read -r owned_serial; do
    [[ -n "$owned_serial" ]] || continue
    stop_emulator "$owned_serial" || status=$?
  done <"$state_dir/android-serial"
  return "$status"
}

emulator_pid() {
  local pid_file="$state_dir/android-emulator-${1#emulator-}.pid"
  [[ -f "$pid_file" ]] && cat "$pid_file"
  return 0
}

stop_emulator() {
  local owned_serial="$1" expected_avd pid
  [[ "$owned_serial" =~ ^emulator-[0-9]+$ ]] || return 1
  expected_avd="$avd_name"
  if [[ -f "$state_dir/android-avd-name" ]]; then
    expected_avd="$(<"$state_dir/android-avd-name")" || return "$?"
  fi
  pid="$(emulator_pid "$owned_serial")"
  process_runs_avd "$pid" "$expected_avd(-[1-9][0-9]*)?" || {
    drop_snapshot_of_dead_emulator "$state_dir/android-emulator-${owned_serial#emulator-}.pid"
    return "$?"
  }
  stop_emulator_process "$owned_serial" "$pid" "$expected_avd(-[1-9][0-9]*)?"
}

clear_ownership() {
  rm -f "$state_dir/android-owned" "$state_dir/android-serial" "$state_dir/android-avd-name" "$local_fallback" "$warm_pool_leases"
  rm -f "$state_dir"/android-emulator-*.pid "$state_dir"/android-emulator-*.snapshot
  rm -rf "$state_dir/renderer"
}

close_inherited_fds() {
  local entry fd bash_script_fd=255
  for entry in /dev/fd/*; do
    fd="${entry##*/}"
    [[ "$fd" =~ ^[0-9]+$ ]] || continue
    ((fd > 2 && fd != bash_script_fd)) || continue
    eval "exec $fd>&-"
  done
}

stop_alone() {
  local status=0
  mkdir -p "$state_dir"
  exec 8>"$state_dir/android-stop.lock"
  python3 -c 'import fcntl, signal, sys; signal.alarm(int(sys.argv[1])); fcntl.flock(8, fcntl.LOCK_EX)' \
    "$concurrent_stop_seconds" 2>/dev/null || {
    echo "qa: another stop of the Android emulators did not end within ${concurrent_stop_seconds}s" >&2
    return 1
  }
  "$@" || status=$?
  exec 8>&-
  return "$status"
}

stop_all() {
  local status=0
  session_follows_command
  release_leased_devices || status=$?
  release_warm_pool_devices || status=$?
  stop_android || status=$?
  bash "$root/mobile/scripts/qa/services.sh" stop || status=$?
  finish_stop "$status"
}

stop_emulators() {
  local status=0
  session_follows_command
  release_leased_devices || status=$?
  release_warm_pool_devices || status=$?
  stop_android || status=$?
  finish_stop "$status"
}

finish_stop() {
  if [[ "$1" != 0 ]]; then
    echo "qa: Android cleanup failed; ownership state was kept" >&2
    return "$1"
  fi
  clear_ownership
  release_emulator_host
}

if [[ "$action" == stop ]]; then
  stop_alone stop_all
  echo "qa: Android environment stopped"
  exit 0
fi
[[ "$action" =~ ^(start|boot|check|prepare|reverse|lease)$ ]] || { echo "usage: $0 [start|boot|check|prepare|reverse DEVICE|stop]" >&2; exit 2; }
sdk_configured() { [[ -n "$sdk_root" ]] && { broker_enabled || [[ -n "$avd_home" ]]; }; }
sdk_complete() { [[ -x "$adb" ]] && { broker_enabled || [[ -x "$emulator" ]]; }; }
sdk_configured || {
  echo "qa: run 'make qa-android-setup' first" >&2
  exit 1
}

export ANDROID_HOME="$sdk_root"
export ANDROID_SDK_ROOT="$sdk_root"
export ANDROID_AVD_HOME="$avd_home"
emulator="$sdk_root/emulator/emulator"
sdk_complete || {
  echo "qa: Android SDK is incomplete; run 'make qa-android-setup'" >&2
  exit 1
}

renderer_threads="${BAUKIT_QA_RENDERER_THREADS:-2}"
[[ "$renderer_threads" =~ ^[1-9][0-9]*$ ]] || {
  echo "qa: BAUKIT_QA_RENDERER_THREADS must be a positive integer" >&2
  exit 2
}
emulator_memory_mb="${BAUKIT_QA_ANDROID_MEMORY_MB:-2048}"
[[ "$emulator_memory_mb" =~ ^[1-9][0-9]*$ ]] || {
  echo "qa: BAUKIT_QA_ANDROID_MEMORY_MB must be a positive integer" >&2
  exit 2
}
emulator_cores="${BAUKIT_QA_ANDROID_CORES:-2}"
[[ "$emulator_cores" =~ ^[1-9][0-9]*$ ]] || {
  echo "qa: BAUKIT_QA_ANDROID_CORES must be a positive integer" >&2
  exit 2
}

adb_checked() {
  local output status=0
  output="$(adb_bounded "$@" 2>&1)" || status=$?
  if ((status)); then
    printf '%s\n' "$output" >&2
    return "$status"
  fi
  CHECKED_OUTPUT="$output"
}

launch_app() {
  local device="$1" status=0
  adb_checked -s "$device" shell am start -n "$qa_app_id/.MainActivity" -W || status=$?
  if ((status)); then
    echo "qa: could not start $qa_app_id on $device" >&2
    return "$status"
  fi
  if grep -q '^Error' <<<"$CHECKED_OUTPUT"; then
    printf '%s\n' "$CHECKED_OUTPUT" >&2
    echo "qa: could not start $qa_app_id on $device" >&2
    return 1
  fi
}

# 10.0.2.2 is this machine only on an emulator that runs here; on a leased phone it is the host of the lease.
# https://developer.android.com/studio/run/emulator-networking
route_host_address() {
  local device="$1" port="$2" rule
  [[ "$device" != emulator-* ]] || return 0
  rule="OUTPUT -d 10.0.2.2 -p tcp --dport $port -j REDIRECT --to-ports $port"
  if adb_checked -s "$device" shell "su 0 iptables -w -t nat -C $rule 2>/dev/null || su 0 iptables -w -t nat -A $rule"; then
    return 0
  fi
  echo "qa: could not send 10.0.2.2:$port on $device to this machine" >&2
  if adb_checked -s "$device" shell "su 0 id -u >/dev/null 2>&1 || echo no-root" && [[ "$CHECKED_OUTPUT" == no-root* ]]; then
    echo "qa: the system image of $device has no 'su 0'; lease a phone with a google_apis image, not google_apis_playstore" >&2
  fi
  return 1
}

apply_reverse() {
  local device="$1" port ports=("$api_port" "${qa_reverse_ports[@]}"{% if context.auth_enabled %} "$keycloak_port"{% endif %})
  for port in "${ports[@]}"; do
    adb_bounded -s "$device" reverse "tcp:$port" "tcp:$port" || return
    route_host_address "$device" "$port" || return
  done
}

{% if context.auth_enabled %}# Chrome's first start in a fresh profile keeps its main thread busy for seconds. Inside the
# login flow that work lands on the Custom Tab's first input, which under host load times out
# as an input dispatch ANR, so Chrome starts once here, before any flow.
warm_chrome() {
  local device="$1"
  adb_bounded -s "$device" shell am force-stop com.android.chrome
  adb_bounded -s "$device" shell 'echo "chrome --disable-fre --no-first-run --no-default-browser-check --force-renderer-accessibility=complete" > /data/local/tmp/chrome-command-line'
  adb_bounded -s "$device" shell settings put global debug_app com.android.chrome
  adb_checked -s "$device" shell am start -W -a android.intent.action.VIEW -d about:blank -p com.android.chrome || {
    echo "qa: could not start Chrome on $device" >&2
    return 1
  }
  adb_bounded -s "$device" shell input keyevent KEYCODE_HOME
}

{% endif %}prepare_device() {
  local device="$1" apk="$2"
  adb_bounded -s "$device" shell settings put global window_animation_scale 0
  adb_bounded -s "$device" shell settings put global transition_animation_scale 0
  adb_bounded -s "$device" shell settings put global animator_duration_scale 0
  apply_reverse "$device"
{% if context.auth_enabled %}  warm_chrome "$device"
{% endif %}  adb_checked -s "$device" install -r "$apk"
  launch_app "$device"
}

prepare_devices() {
  local device pid status=0 pids=()
  for device in "${serials[@]}"; do
    qa_prepare_device "$device" "$qa_apk_path" &
    pids+=("$!")
  done
  for pid in "${pids[@]}"; do
    wait "$pid" || status=$?
  done
  return "$status"
}

prepare_android() {
  if [[ "${BAUKIT_QA_SKIP_BUILD:-0}" != 1 ]]; then
    qa_build_apk
  fi
  [[ -f "$qa_apk_path" ]] || { echo "qa: missing $qa_apk_path; run 'make qa-android-build'" >&2; exit 1; }
  prepare_devices
  echo "qa: Android app ready on ${serials[*]}"
  echo "qa: run 'make e2e-android-live' or inspect the emulator, then 'make qa-android-down'"
}

# `prepare` installs on emulators that `boot` started; without them every adb call waits out its timeout.
require_booted_emulators() {
  local devices device missing=()
  devices="$(adb_bounded devices)"
  for device in "${serials[@]}"; do
    awk -v serial="$device" '$1 == serial && $2 == "device" { found = 1 } END { exit !found }' <<<"$devices" ||
      missing+=("$device")
  done
  [[ -n "${missing[*]:-}" ]] || return 0
  echo "qa: no booted Android emulator on ${missing[*]}; run 'sh scripts/quality-gate.sh --step android-boot' (or 'bash mobile/scripts/qa/android-env.sh boot') first" >&2
  exit 1
}

booted_serials() {
  if broker_enabled; then
    mapfile -t serials <"$state_dir/android-serial"
    return "$?"
  fi
  [[ ! -s "$state_dir/android-serial" ]] || mapfile -t serials < <(grep -v '^$' "$state_dir/android-serial")
  require_booted_emulators
}

reject_foreign_emulators() {
  local devices candidate
  devices="$(adb_bounded devices)"
  for candidate in "${serials[@]}"; do
    if printf '%s\n' "$devices" | awk '{print $1}' | grep -Fxq "$candidate" && [[ ! -f "$state_dir/android-owned" ]]; then
      echo "qa: $candidate is already in use by an emulator this target did not start" >&2
      exit 1
    fi
  done
}

avd_for_index() {
  if (($1 == 0)); then
    printf '%s\n' "$avd_name"
  else
    printf '%s-%s\n' "$avd_name" "$1"
  fi
}

select_avd() {
  index_avd="$(avd_for_index "$1")"
  avd_dir="$avd_home/$index_avd.avd"
  snapshot_name="$(snapshot_name_for "$avd_dir/config.ini")" || return "$?"
  snapshot_dir="$avd_dir/snapshots/$snapshot_name"
  snapshot_ready="$avd_dir/$snapshot_name.ready"
}

# Concurrent -read-only instances of one AVD crash in the emulator's disk re-open path, so
# every extra emulator boots its own AVD, cloned from the base AVD's config.ini.
ensure_avd_clone() {
  local clone base_dir="$avd_home/$avd_name.avd" clone_dir
  clone="$(avd_for_index "$1")"
  clone_dir="$avd_home/$clone.avd"
  [[ -f "$base_dir/config.ini" ]] || { echo "qa: AVD '$avd_name' has no config.ini; run 'make qa-android-setup'" >&2; exit 1; }
  if cmp -s "$base_dir/config.ini" "$clone_dir/baukit-base-config.ini"; then
    return 0
  fi
  if [[ -d "$clone_dir" ]]; then
    echo "qa: recreating AVD '$clone' because '$avd_name' changed its config"
    rm -rf "$clone_dir"
  fi
  mkdir -p "$clone_dir"
  cp "$base_dir/config.ini" "$clone_dir/config.ini"
  {
    echo "avd.ini.encoding=UTF-8"
    echo "path=$clone_dir"
    echo "path.rel=avd/$clone.avd"
    grep '^target=' "$avd_home/$avd_name.ini" || true
  } >"$avd_home/$clone.ini"
  cp "$base_dir/config.ini" "$clone_dir/baukit-base-config.ini"
}

launch_emulator() {
  local index="$1" relaunch="${2:-}" port=$((emulator_port + 2 * $1)) log="$state_dir/android-emulator.log"
  local pid_file="$state_dir/android-emulator-$port.pid"
  rm -f "${pid_file%.pid}.snapshot"
  require_free_emulator_ports "$port" BAUKIT_QA_ANDROID_PORT || exit 1
  local emulator_args=(
    -avd "$index_avd"
    -port "$port"
    -no-snapshot-save
    -no-audio
    -no-boot-anim
    -no-metrics
    -skip-adb-auth
    "${guest_args[@]}"
  )
  if [[ -f "$snapshot_ready" ]]; then
    emulator_args+=(-snapshot "$snapshot_name")
    record_loaded_snapshot "$pid_file" "$snapshot_ready" || exit 1
  else
    explain_cold_boot "$snapshot_ready"
    emulator_args+=(-no-snapshot-load)
  fi
  if ((index > 0)); then
    log="$state_dir/android-emulator-$port.log"
  fi
  if [[ "${BAUKIT_QA_HEADLESS:-0}" == 1 ]]; then
    emulator_args+=(-no-window)
  fi
  if [[ -n "$relaunch" && -f "$log" ]]; then
    mv "$log" "$log.crashed"
  fi
  hold_signals
  (
    close_inherited_fds
    cd "$state_dir/renderer"
    export LP_NUM_THREADS="$renderer_threads"
    exec nohup bash "$root/mobile/scripts/qa/android-emulator.sh" "$emulator" "${emulator_args[@]}"
  ) >"$log" 2>&1 &
  record_emulator "$pid_file" "$!" || exit 1
  [[ -n "$relaunch" ]] || printf 'emulator-%s\n' "$port" >> "$state_dir/android-serial" || exit 1
  release_signals
}

declare -A relaunched_emulators=()

emulator_log() {
  if [[ "$1" == "${serials[0]}" ]]; then
    printf '%s\n' "$state_dir/android-emulator.log"
  else
    printf '%s\n' "$state_dir/android-$1.log"
  fi
}

report_failed_boot() {
  local device="$1" pid
  [[ "$2" == 1 && "$device" == emulator-* ]] || return 0
  pid="$(emulator_pid "$device")"
  [[ -n "$pid" ]] || return 0
  report_emulator_exit "$device" "$pid" "$(emulator_log "$device")"
}

await_boot() {
  local status=0 pid
  if [[ "$1" == emulator-* ]]; then pid="$(emulator_pid "$1")"; else pid="$(forwarding_lease_pid)"; fi
  python3 "$root/mobile/scripts/qa/android-adb.py" --wait-for-boot "$adb" "$1" "$pid" || status=$?
  report_failed_boot "$1" "$status"
  ((status == 0)) || return "$status"
  [[ "$1" != emulator-* ]] || drop_refused_snapshot "$state_dir/android-emulator-${1#emulator-}.pid" "$(emulator_log "$1")"
}

wait_for_emulator_boot() {
  local device="$1" status=0 index
  await_boot "$device" || status=$?
  ((status != 0)) && [[ "$device" == emulator-* && -z "${relaunched_emulators[$device]:-}" ]] || return "$status"
  index="$(((${device#emulator-} - emulator_port) / 2))"
  select_avd "$index" || return "$?"
  if [[ -f "$snapshot_ready" ]]; then
    drop_snapshot "$snapshot_ready" "$device did not boot from snapshot $snapshot_name"
  elif ((status != emulator_exited_status)); then
    return "$status"
  fi
  relaunched_emulators[$device]=1
  stop_emulator "$device" || return "$?"
  echo "qa: relaunching $device once" >&2
  launch_emulator "$index" relaunch
  await_boot "$device"
}

started_emulator_pids() {
  local pid_file pid
  for pid_file in "$state_dir"/android-emulator-*.pid; do
    [[ -f "$pid_file" ]] || continue
    pid="$(<"$pid_file")"
    [[ "$pid" =~ ^[1-9][0-9]*$ ]] && printf '%s\n' "$pid"
  done
  return 0
}

stop_started_emulators() { stop_alone stop_emulators; }

await_emulator() {
  local device="$1"
  if ! wait_for_emulator_boot "$device"; then
    echo "qa: Android emulator $device did not boot; see $state_dir/android-emulator*.log" >&2
    exit 1
  fi
  python3 "$root/mobile/scripts/qa/android-adb.py" --wait-until-ready "$adb" "$device" "$state_dir/android-health.log" || {
    echo "qa: Android on $device booted but is not ready for a test run; see $state_dir/android-health.log" >&2
    exit 1
  }
  ((android_wifi)) || return 0
  adb_bounded -s "$device" shell cmd connectivity airplane-mode disable >/dev/null
  adb_bounded -s "$device" shell svc wifi enable >/dev/null
  python3 "$root/mobile/scripts/qa/android-adb.py" --wait-for-wifi-route "$adb" "$device" || exit 1
}

lock_snapshot() {
  mkdir -p "$avd_dir"
  exec 9>"$avd_dir/baukit-snapshot.lock"
  host_lock lock 9 "$avd_dir/baukit-snapshot.lock" "${snapshot_lock_seconds:?}" || exit 1
}

delete_stale_snapshot_tags() {
  local serial="$1" dir="$2" keep="$3" avd="$4" listing tags tag
  listing="$(adb_bounded -s "$serial" emu avd snapshot list)" || return "$?"
  tags="$(python3 "$root/mobile/scripts/qa/android-adb.py" --stale-snapshot-tags "$dir" "$keep" "$avd" <<<"$listing")" || return "$?"
  while IFS= read -r tag; do
    [[ -n "$tag" ]] || continue
    adb_bounded -s "$serial" emu avd snapshot delete "$tag" >/dev/null || return "$?"
    echo "qa: deleted stale qcow2 snapshot tag $tag"
  done <<<"$tags"
}

boot_and_save_snapshot() {
  launch_emulator "$1"
  await_emulator "${serials[$1]}"
  save_snapshot "${serials[$1]}"
}

save_snapshot() {
  local serial="$1"
{% if context.auth_enabled %}  warm_chrome "$serial" || exit 1
{% endif %}  python3 "$root/mobile/scripts/qa/android-adb.py" --settle "$adb" "$serial" || exit 1
  # The snapshot keeps whatever window has focus, an ANR dialog from the settle included.
  python3 "$root/mobile/scripts/qa/android-adb.py" --wait-for-idle "$adb" "$serial" || {
    echo "qa: systemui did not become idle on $serial; not saving the snapshot" >&2
    exit 1
  }
  python3 "$root/mobile/scripts/qa/android-adb.py" --check-health "$adb" "$serial" "$state_dir/android-health.log"
  adb_bounded -s "$serial" logcat -b all -c >/dev/null
  rm -rf "$snapshot_dir"
  python3 "$root/mobile/scripts/qa/android-adb.py" --save-snapshot "$adb" "$serial" "$snapshot_name" || exit 1
  mark_snapshot_ready "$snapshot_ready"
  echo "qa: saved quick-boot snapshot $snapshot_name"
  python3 "$root/mobile/scripts/qa/android-adb.py" --prune-snapshots "$avd_dir" "$snapshot_name" "$index_avd"
  delete_stale_snapshot_tags "$serial" "$avd_dir" "$snapshot_name" "$index_avd"
}

# Extra AVDs copy the base snapshot instead of cold-booting one after another, so the first
# start saves the base snapshot and stops that emulator before the copies.
prepare_base_snapshot() {
  select_avd 0
  [[ ! -f "$snapshot_ready" ]] || return 0
  lock_snapshot
  if [[ ! -f "$snapshot_ready" ]]; then
    boot_and_save_snapshot 0
    stop_emulator "${serials[0]}" || exit 1
    rm -f "$state_dir/android-emulator-${serials[0]#emulator-}.pid"
    : > "$state_dir/android-serial"
  fi
  exec 9>&-
}

seed_clone() {
  [[ -f "$snapshot_ready" ]] && return 0
  python3 "$root/mobile/scripts/qa/android-adb.py" --seed-clone "$avd_home/$avd_name.avd" "$avd_dir" "$snapshot_name" ||
    echo "qa: cold-booting $index_avd because $avd_name has no stopped $snapshot_name snapshot to copy"
}

seed_clones() {
  local index
  for ((index = 1; index < emulator_count; index++)); do
    ensure_avd_clone "$index"
    select_avd "$index"
    lock_snapshot
    seed_clone
    exec 9>&-
  done
}

boot_emulators() {
  local index
  local -A awaited=()
  mkdir -p "$state_dir"
  clean_up_on_failure stop_started_emulators
  emulator_features="-Vulkan"
  if ((android_wifi)); then
    emulator_features="$emulator_features,-WiFiPacketStream"
  fi
  set_guest_args
  mkdir -p "$state_dir/renderer"
  printf '[Processor]\nThreadCount=%s\n[Testing]\nDisableServer=1\n' "$renderer_threads" > "$state_dir/renderer/SwiftShader.ini"
  : > "$state_dir/android-serial"
  printf '%s\n' "$avd_name" > "$state_dir/android-avd-name"
  touch "$state_dir/android-owned"
  if ((emulator_count > 1)); then
    prepare_base_snapshot
    seed_clones
  fi
  for ((index = 0; index < emulator_count; index++)); do
    ((index == 0)) || ensure_avd_clone "$index"
    select_avd "$index"
    if [[ -f "$snapshot_ready" ]]; then
      launch_emulator "$index"
      continue
    fi
    lock_snapshot
    if [[ -f "$snapshot_ready" ]]; then
      launch_emulator "$index"
    else
      boot_and_save_snapshot "$index"
      awaited[${serials[index]}]=1
    fi
    exec 9>&-
  done
  for index in "${!serials[@]}"; do
    [[ -z "${awaited[${serials[index]}]:-}" ]] || continue
    await_emulator "${serials[index]}"
    replace_lost_snapshot "$index"
  done
}

# An emulator that could not use its snapshot booted cold. Without a new one every start would.
replace_lost_snapshot() {
  select_avd "$1"
  [[ ! -f "$snapshot_ready" ]] || return 0
  lock_snapshot
  save_snapshot "${serials[$1]}"
  exec 9>&-
}

# Extra emulators start only on a quiet host; declared Maestro shards need every device they name.
admit_extra_emulators() {
  local reasons
  ((emulator_count > 1)) || return 0
  if [[ -n "${qa_maestro_shards[*]:-}" ]]; then
    echo "qa: starting $emulator_count emulators because qa_maestro_shards needs one per shard"
    return 0
  fi
  if reasons="$(python3 "$root/mobile/scripts/qa/android-adb.py" --spare-capacity)"; then
    echo "qa: host has spare capacity; starting $emulator_count emulators"
    return 0
  fi
  echo "qa: host has no spare capacity ($reasons); starting 1 emulator instead of $emulator_count"
  emulator_count=1
  set_serials
}

require_emulator_per_shard() {
  local shards=0
  for _ in "${qa_maestro_shards[@]}"; do shards=$((shards + 1)); done
  ((shards > emulator_count)) || return 0
  echo "qa: qa_maestro_shards declares $shards Maestro shards, but only $emulator_count Android emulators would start. Set BAUKIT_QA_ANDROID_EMULATORS=$shards, or replace qa_maestro_shards in mobile/scripts/qa/local.sh with a qa_maestro_flows hook that runs every flow on one device" >&2
  exit 1
}

# Inside the gate, host load counts the gate's own other lanes. The cores it granted this step
# are held for emulators, so they decide how many start.
admit_gate_emulators() {
  local granted="${BAUKIT_GATE_EMULATOR_CORES_GRANTED:-}" fit
  [[ "$granted" =~ ^[0-9]+$ ]] || return 1
  fit=$((granted / cores_per_emulator))
  ((fit >= 1)) || fit=1
  if ((emulator_count > fit)); then
    emulator_count=$fit
    set_serials
  fi
  require_emulator_per_shard
  echo "qa: the gate granted $granted cores for emulators; starting $emulator_count"
}

# The lease script gives its leases back when it fails. One that ended well left them to this script.
stop_lease_script() {
  if [[ -n "$lease_script_pid" ]]; then
    kill -TERM "$lease_script_pid" 2>/dev/null || true
    wait "$lease_script_pid" 2>/dev/null || true
  fi
  release_leases_after_failure
}

lease_script_pid=""
lease_in_child() {
  local status=0
  clean_up_on_failure stop_lease_script
  hold_signals
  BAUKIT_QA_DEVICE_LEASE_SCRIPT_PID="$$" bash "${BASH_SOURCE[0]}" lease &
  lease_script_pid=$!
  release_signals
  wait "$lease_script_pid" || status=$?
  ((status != 0)) || clean_up_on_failure release_leases_after_failure
  lease_script_pid=""
  return "$status"
}

acquire_devices() {
  rm -f "$local_fallback"
  start_session
  if broker_enabled && [[ "${BAUKIT_GATE_ANDROID_HOST_LOCK:-}" == fallback ]]; then
    : >"$local_fallback"
  elif broker_enabled; then
    local status=0
    lease_in_child || status=$?
    if ((status == 0)); then
      mapfile -t serials <"$state_dir/android-serial"
      serial="${serials[0]}"
      session_follows ""
      return "$?"
    fi
    local_emulators_installed || exit "$status"
    echo "qa: the device broker gave no ready emulators; booting local emulators instead" >&2
    : >"$local_fallback"
    start_session
  fi
  acquire_emulator_host
  if warm_pool_enabled; then
    admit_gate_emulators || true
    acquire_warm_pool_devices
    session_follows "$(warm_pool_emulator_pids)"
    return "$?"
  fi
  reject_foreign_emulators
  if ! admit_gate_emulators; then
    python3 "$root/mobile/scripts/qa/android-adb.py" --wait-for-load || exit 1
    admit_extra_emulators
  fi
  boot_emulators
  session_follows "$(started_emulator_pids)"
}

[[ ! "$action" =~ ^(start|boot)$ ]] || require_emulator_per_shard
renew_session

case "$action" in
  start)
    stop_alone stop_all
    mkdir -p "$state_dir"
    bash "$root/mobile/scripts/qa/services.sh" start
    acquire_devices
    prepare_android
    ;;
  boot)
    stop_alone stop_emulators
    acquire_devices
    echo "qa: Android emulators booted on ${serials[*]}"
    ;;
  check)
    booted_serials
    ;;
  prepare)
    booted_serials
    prepare_android
    ;;
  lease)
    lease_devices
    ;;
  reverse)
    [[ "${2:-}" =~ ^(emulator-[0-9]+|[A-Za-z0-9.-]+:[0-9]+)$ ]] || { echo "usage: $0 reverse emulator-<port>|<host>:<port>" >&2; exit 2; }
    apply_reverse "$2"
    ;;
esac
