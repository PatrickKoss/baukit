#!/usr/bin/env bash
set -euo pipefail

example_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=../../../scripts/expo-ios-conformance.sh
source "$example_dir/../../scripts/expo-ios-conformance.sh"

# The flow starts the app again, so a dead driver may repeat it, also after a tap.
run_keyboard_flow() {
  local flow="$example_dir/maestro/keyboard-group.yaml" output
  output="$(mktemp -d "$artifacts/maestro-XXXXXX")"
  expo_ios_run_flow "$flow" "keyboard-$1" "$output" reuse-driver && return 0
  (($(expo_ios_count_in_maestro_log "$output" "$DEAD_DRIVER_LOG_TEXT") > 0)) || return 1
  echo "Maestro's driver died in the keyboard flow $1. The flow runs once more with a new driver" >&2
  expo_ios_explain_dead_driver "$output"
  output="$(mktemp -d "$artifacts/maestro-XXXXXX")"
  expo_ios_run_flow "$flow" "keyboard-$1" "$output"
}

# Arguments: on or off. A flow that stops halfway still gets its numbers printed.
run_keyboard_group() {
  local mode="$1" status=0 samples="$artifacts/keyboard-group-$1.txt"
  printf 'baukit-conformance://keyboard/group/%s\n' "$mode" \
    > "$(dirname "$(expo_ios_result_path)")/conformance-link.txt"
  : > "$samples"
  run_keyboard_flow "$mode" || status=1
  xcrun simctl io "$simulator_udid" screenshot "$artifacts/keyboard-group-$mode.png" >/dev/null 2>&1 || true
  expo_ios_read_result "$samples"
  python3 "$EXPO_IOS_SCRIPTS/expo_ios_keyboard_probe.py" "$samples" "$mode" || status=1
  if ((status != 0)); then
    echo "The last samples of the keyboard group $mode:" >&2
    tail -n 40 "$samples" >&2
  fi
  return "$status"
}

expo_ios_run_device "$example_dir"

# iOS covers the keys with an introduction to slide typing until this is set.
xcrun simctl spawn "$simulator_udid" defaults write com.apple.keyboard.preferences \
  DidShowContinuousPathIntroduction -bool true ||
  echo "The introduction to slide typing could not be turned off, it may cover the keys" >&2

keyboard_status=0
for mode in off on; do
  run_keyboard_group "$mode" || keyboard_status=1
done
exit "$keyboard_status"
