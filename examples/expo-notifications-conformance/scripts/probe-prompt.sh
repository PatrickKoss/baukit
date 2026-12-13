#!/usr/bin/env bash
# Temporary: finds out why iOS does not answer the app's question about its notification settings.
set -euo pipefail

example_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=../../../scripts/expo-ios-conformance.sh
source "$example_dir/../../scripts/expo-ios-conformance.sh"

ANSWER_SECONDS=60
AFTER_ACTION_SECONDS=120
TOTAL_SECONDS=1200
SAMPLE_SECONDS=2
MARKER=BAUKIT_NOTIFICATIONS_PERMISSION

note() { echo "PROBE $PROBE_ACTION t=${SECONDS}s $*"; }

# Prints the pid of a Simulator service whose label matches the pattern.
service_pid() {
  xcrun simctl spawn "$simulator_udid" launchctl list | awk -v label="$1" '$3 ~ label && $1 != "-" { pid = $1 } END { print pid }'
}

# Arguments: a name for the files of this moment.
sample_services() {
  local label pid
  for label in 'com.apple.dasd$' 'com.apple.SpringBoard$' 'usernotificationsd$' 'notificationsconformance'; do
    pid="$(service_pid "$label")" || true
    note "sample $1 $label pid ${pid:-none}"
    if [[ -z "$pid" ]]; then continue; fi
    sample "$pid" "$SAMPLE_SECONDS" -mayDie -file "$artifacts/sample-$1-${label//[^A-Za-z.]/}.txt" >/dev/null 2>&1 ||
      note "sample of $label failed"
  done
}

# Waits until the app has its answer or the given second of this script.
await_answer() {
  while ((SECONDS < $1)); do
    expo_ios_read_result "$artifacts/result.txt"
    if grep -q "$MARKER" "$artifacts/result.txt"; then return 0; fi
    sleep 2
  done
  return 1
}

restart_service() {
  local pid
  pid="$(service_pid "$1")"
  note "kill $1 pid ${pid:-none}"
  kill -9 "$pid"
  sleep 5
  note "$1 runs again as pid $(service_pid "$1")"
}

relaunch() {
  local attempt
  for attempt in 1 2 3 4 5 6; do
    note "relaunch, attempt $attempt"
    if expo_ios_launch; then return 0; fi
    sleep 10
  done
  return 1
}

finish() {
  note "$1"
  sleep 10
  xcrun simctl io "$simulator_udid" screenshot "$artifacts/end.png" >/dev/null
  cat "$artifacts/result.txt"
  uptime
  exit 1
}

expo_ios_init "$example_dir" dev.baukit.notificationsconformance
expo_ios_prepare @baukit/localization-core @baukit/notifications-core @baukit/notifications-expo
expo_ios_build
expo_ios_start_metro
xcrun simctl list runtimes
if [[ "$PROBE_ACTION" == ios-27-0 ]]; then
  BAUKIT_IOS_RUNTIME=com.apple.CoreSimulator.SimRuntime.iOS-27-0
fi
expo_ios_boot
expo_ios_install

SECONDS=0
uptime
expo_ios_launch
if await_answer "$ANSWER_SECONDS"; then finish "answered without help"; fi
note "no answer"
uptime
cat "$artifacts/result.txt"
sample_services before

case "$PROBE_ACTION" in
  dasd) restart_service 'com.apple.dasd$' ;;
  springboard)
    restart_service 'com.apple.SpringBoard$'
    relaunch
    ;;
esac
if await_answer $((SECONDS + AFTER_ACTION_SECONDS)); then finish "answered after the action"; fi
sample_services after
if [[ "$PROBE_ACTION" == dasd ]]; then
  relaunch
fi
if await_answer "$TOTAL_SECONDS"; then finish "answered late"; fi
sample_services end
finish "never answered"
