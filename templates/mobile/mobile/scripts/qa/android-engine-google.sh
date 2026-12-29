#!/usr/bin/env bash
set -euo pipefail

scripts="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
state_dir="${BAUKIT_QA_STATE_DIR:-$(cd "$scripts/../.." && pwd)/.qa}"
sdk_root="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
if [[ -z "$sdk_root" && -f "$state_dir/android-home" ]]; then
  sdk_root="$(<"$state_dir/android-home")"
fi
adb="$sdk_root/platform-tools/adb"

emulator_version() {
  local properties="$sdk_root/emulator/source.properties" revision=""
  if [[ -n "${BAUKIT_QA_DEVICE_BROKER:-}" && ! -f "$state_dir/android-local" ]]; then
    echo "on leased devices"
    return
  fi
  [[ ! -f "$properties" ]] || revision="$(sed -n 's/^Pkg\.Revision *= *//p' "$properties")"
  echo "${revision:-(no emulator package found)}"
}

require_sdk() { [[ -n "$sdk_root" ]] || { echo "qa: Android SDK location is missing" >&2; exit 1; }; }

run_adb() { python3 "$scripts/android-adb.py" "$@"; }

print_device_log() {
  local device="$1"
  [[ "$device" =~ ^(emulator-[0-9]+|[A-Za-z0-9.-]+:[0-9]+)$ ]] || {
    echo "usage: $0 logs emulator-<port>|<host>:<port>" >&2
    exit 2
  }
  require_sdk
  export ADB_LOCAL_TRANSPORT_MAX_PORT=5699
  exec python3 "$scripts/android-adb.py" "$adb" -s "$device" logcat -d -v threadtime
}

check_devices() {
  local device
  local -a devices
  command -v maestro >/dev/null || {
    echo "qa: Maestro is required; install it from https://docs.maestro.dev/getting-started/installing-maestro" >&2
    exit 1
  }
  [[ -f "$state_dir/android-serial" ]] || { echo "qa: no live android QA environment; start it first" >&2; exit 1; }
  mapfile -t devices < <(grep -v '^$' "$state_dir/android-serial")
  [[ -n "${devices[*]:-}" ]] || { echo "qa: $state_dir/android-serial names no device" >&2; exit 1; }
  require_sdk
  for device in "${devices[@]}"; do
    run_adb --check-health "$adb" "$device" "$state_dir/android-health.log" >&2
  done
  printf '%s\n' "${devices[@]}"
}

print_chrome_version() {
  run_adb "$adb" -s "$1" shell dumpsys package com.android.chrome 2>&1 |
    awk -v device="$1" '/versionName=/ {print "chrome " $0; found=1; exit} END {if (!found) print "chrome versionName not found on " device}'
}

has_direct_ports() {
  local serial
  for serial in "$@"; do
    [[ "$serial" =~ ^emulator-[0-9]+$ ]] || return 1
  done
}

await_devices() {
  local grace_seconds="$1"
  local -a extra=()
  shift
  if has_direct_ports "$@"; then extra=(--own-only); fi
  run_adb --await-devices "${extra[@]}" "$adb" "$grace_seconds" "$@"
}

free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()'
}

run_flow() {
  local device="$1" console_port
  local -a target
  shift
  if [[ "$device" =~ ^emulator-([0-9]+)$ ]]; then
    console_port="${BASH_REMATCH[1]}"
    target=(--host localhost --port "$((console_port + 1))" --driver-host-port "$((7001 + (console_port - 5554) / 2))")
  else
    target=(--device "$device" --driver-host-port "$(free_port)")
  fi
  exec maestro "${target[@]}" "$@"
}

case "${1:-}" in
  start | boot | stop) exec bash "$scripts/android-env.sh" "$1" ;;
  install) exec bash "$scripts/android-env.sh" prepare ;;
  serial)
    bash "$scripts/android-env.sh" check
    grep -v '^$' "$state_dir/android-serial"
    ;;
  logs) print_device_log "${2:-}" ;;
  version) emulator_version ;;
  devices) check_devices ;;
  capacity) python3 "$scripts/android-adb.py" --spare-capacity ;;
  keyboard) run_adb --warm-keyboard "$adb" "$2" ;;
  attached) run_adb --attached "$adb" "$2" ;;
  connect) exec bash "$scripts/android-env.sh" reverse "$2" ;;
  await) await_devices "${@:2}" ;;
  unready) run_adb --report-unready "$adb" "${@:2}" ;;
  open-log)
    print_chrome_version "$2" || true
    run_adb "$adb" -s "$2" logcat -c || true
    ;;
  follow-log) exec "$adb" -s "$2" logcat -v threadtime ;;
  processes) run_adb "$adb" -s "$2" shell pidof "$3" ;;
  check-log) python3 "$scripts/android-app-log.py" "${@:3}" ;;
  maestro) run_flow "${@:2}" ;;
  *) echo "usage: $0 ACTION; android.sh lists the actions" >&2; exit 2 ;;
esac
