#!/usr/bin/env bash
set -euo pipefail

scripts="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
state_dir="${BAUKIT_QA_STATE_DIR:-$(cd "$scripts/../.." && pwd)/.qa}"
sdk_root="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
if [[ -z "$sdk_root" && -f "$state_dir/android-home" ]]; then
  sdk_root="$(<"$state_dir/android-home")"
fi

emulator_version() {
  local properties="$sdk_root/emulator/source.properties" revision=""
  if [[ -n "${BAUKIT_QA_DEVICE_BROKER:-}" && ! -f "$state_dir/android-local" ]]; then
    echo "on leased devices"
    return
  fi
  [[ ! -f "$properties" ]] || revision="$(sed -n 's/^Pkg\.Revision *= *//p' "$properties")"
  echo "${revision:-(no emulator package found)}"
}

print_device_log() {
  local device="$1"
  [[ "$device" =~ ^(emulator-[0-9]+|[A-Za-z0-9.-]+:[0-9]+)$ ]] || {
    echo "usage: $0 logs emulator-<port>|<host>:<port>" >&2
    exit 2
  }
  [[ -n "$sdk_root" ]] || { echo "qa: Android SDK location is missing" >&2; exit 1; }
  export ADB_LOCAL_TRANSPORT_MAX_PORT=5699
  exec python3 "$scripts/android-adb.py" "$sdk_root/platform-tools/adb" -s "$device" logcat -d -v threadtime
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
  *) echo "usage: $0 start|boot|install|serial|logs DEVICE|stop|version" >&2; exit 2 ;;
esac
