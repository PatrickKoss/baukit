#!/usr/bin/env bash
set -euo pipefail

mobile_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
state_dir="${BAUKIT_QA_STATE_DIR:-$mobile_dir/.qa}"
action="${1:-prepare}"
device_name="${BAUKIT_QA_IOS_DEVICE:-{{ context.app_name }}-qa}"

require_macos() {
  [[ "$(uname -s)" == Darwin ]] || {
    echo "qa: iOS Simulator requires macOS and Xcode" >&2
    exit 1
  }
  command -v xcrun >/dev/null || { echo "qa: Xcode command-line tools are required" >&2; exit 1; }
  command -v python3 >/dev/null || { echo "qa: python3 is required" >&2; exit 1; }
}

find_device() {
  xcrun simctl list devices available -j | python3 -c '
import json, sys
name = sys.argv[1]
devices = json.load(sys.stdin).get("devices", {})
print(next((item["udid"] for values in devices.values() for item in values if item.get("name") == name and item.get("isAvailable", True)), ""))
' "$device_name"
}

# Newest runtime that supports a numbered iPhone; some runtimes list only special models.
select_runtime_and_device_type() {
  xcrun simctl list runtimes available -j | python3 -c '
import json, re, sys

def version(runtime):
    return [int(part) for part in re.findall(r"\d+", runtime.get("version", "0"))]

def iphone_number(device_type):
    match = re.fullmatch(r"iPhone (\d+)", device_type["name"])
    return int(match[1]) if match else 0

runtimes = [
    value for value in json.load(sys.stdin)["runtimes"]
    if ".SimRuntime.iOS-" in value["identifier"]
]
if not runtimes:
    sys.exit("qa: Xcode has no available iOS Simulator runtime; run: xcodebuild -downloadPlatform iOS")
for runtime in sorted(runtimes, key=version, reverse=True):
    newest = max(runtime.get("supportedDeviceTypes", []), key=iphone_number, default=None)
    if newest and iphone_number(newest):
        print(runtime["identifier"], newest["identifier"])
        sys.exit()
sys.exit("qa: no iOS Simulator runtime supports a numbered iPhone")
'
}

# The flows need no window, so a Mac without a window server still runs them.
show_window() {
  local developer_dir
  developer_dir="$(xcode-select -p)"
  if [[ -d "$developer_dir/Applications/Simulator.app" ]]; then
    open -a "$developer_dir/Applications/Simulator.app" --args -CurrentDeviceUDID "$1"
  else
    open -a "$developer_dir/../Applications/DeviceHub.app"
  fi || echo "qa: the Simulator runs without a window" >&2
}

prepare() {
  local selection
  require_macos
  udid="$(find_device)"
  if [[ -z "$udid" ]]; then
    selection="$(select_runtime_and_device_type)"
    udid="$(xcrun simctl create "$device_name" "${selection#* }" "${selection%% *}")"
    echo "qa: created Simulator '$device_name' with ${selection#* } on ${selection%% *}"
  fi

  mkdir -p "$state_dir"
  printf '%s\n' "$udid" > "$state_dir/ios-udid"
  echo "qa: iOS Simulator '$device_name' ready ($udid)"
}

case "$action" in
  prepare)
    prepare
    ;;
  boot)
    prepare
    udid="$(<"$state_dir/ios-udid")"
    xcrun simctl boot "$udid" >/dev/null 2>&1 || true
    xcrun simctl bootstatus "$udid" -b
    show_window "$udid"
    touch "$state_dir/ios-owned"
    echo "qa: iOS Simulator booted ($udid)"
    ;;
  stop)
    if [[ "$(uname -s)" == Darwin && -f "$state_dir/ios-owned" && -f "$state_dir/ios-udid" ]]; then
      xcrun simctl shutdown "$(<"$state_dir/ios-udid")" >/dev/null 2>&1 || true
    fi
    rm -f "$state_dir/ios-owned"
    echo "qa: iOS Simulator stopped"
    ;;
  *)
    echo "usage: $0 [prepare|boot|stop]" >&2
    exit 2
    ;;
esac
