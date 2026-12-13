#!/usr/bin/env bash
set -euo pipefail

example_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=../../../scripts/expo-ios-conformance.sh
source "$example_dir/../../scripts/expo-ios-conformance.sh"

fail_marker="BAUKIT_NOTIFICATIONS_CONFORMANCE_FAIL"
flow="$example_dir/maestro/answer-prompt.yaml"

expo_ios_init "$example_dir" dev.baukit.notificationsconformance
expo_ios_require_maestro
expo_ios_prepare @baukit/localization-core @baukit/notifications-core @baukit/notifications-expo
expo_ios_build
expo_ios_start_metro
expo_ios_boot
expo_ios_install

expo_ios_launch_with_flow "$flow" --env ANSWER=Allow
expo_ios_await_markers "$fail_marker" BAUKIT_HERMES_VECTORS_PASS BAUKIT_NOTIFICATIONS_GRANTED_PASS
cp "$artifacts/result.txt" "$artifacts/result-granted.txt"

expo_ios_reset
# Maestro reads the text as a pattern, and the button has a typographic apostrophe.
expo_ios_launch_with_flow "$flow" --env "ANSWER=Don.t Allow"
expo_ios_await_markers "$fail_marker" BAUKIT_HERMES_VECTORS_PASS BAUKIT_NOTIFICATIONS_DENIED_PASS
