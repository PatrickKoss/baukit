# Shared steps for the Expo iOS Simulator conformance apps under examples/.
# Source it from a run script, then call expo_ios_init first.
# shellcheck shell=bash

MINIMUM_BASH_MAJOR=5
RESULT_SECONDS="${BAUKIT_IOS_RESULT_SECONDS:-480}"
# The apps' saveResult writes this file, relative to the app's data container.
RESULT_FILE=Documents/conformance-result.txt
# The port a debug build asks for its JavaScript.
METRO_PORT=8081
BUNDLE_SECONDS=600
# Right after the first boot a hosted Mac needs more than the 2 minutes Maestro allows its driver.
DRIVER_START_MILLISECONDS=600000
TAP_LOG_TEXT='Try tapping at ('
DEAD_DRIVER_LOG_TEXT='Device unreachable while processing'
EXPO_IOS_SCRIPTS="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
EXPO_IOS_QA_SCRIPTS="$EXPO_IOS_SCRIPTS/../templates/mobile/mobile/scripts/qa"
# shellcheck source=scripts/expo-conformance.sh
source "$EXPO_IOS_SCRIPTS/expo-conformance.sh"

expo_ios_require() {
  echo "$1" >&2
  exit 1
}

# Arguments: the example directory and the bundle id.
expo_ios_init() {
  example_dir="$1"
  app_id="$2"
  local tool
  [[ "$(uname -s)" == Darwin ]] || expo_ios_require "The iOS Simulator requires macOS and Xcode"
  ((BASH_VERSINFO[0] >= MINIMUM_BASH_MAJOR)) ||
    expo_ios_require "bash $MINIMUM_BASH_MAJOR is required (PATH finds bash $BASH_VERSION); fix: brew install bash"
  for tool in xcrun xcodebuild pod python3 corepack; do
    command -v "$tool" >/dev/null || expo_ios_require "$tool is required"
  done
  repo_dir="$(cd "$example_dir/../.." && pwd)"
  artifacts="$example_dir/artifacts"
  mkdir -p "$artifacts"
  rm -f "$artifacts/launched"
  : > "$artifacts/metro.log"
  : > "$artifacts/result.txt"
  simulator_udid=""
  metro_pid=""
  trap expo_ios_cleanup EXIT
  trap 'exit 143' TERM
  trap 'exit 130' INT
}

# The flow file needs the Maestro version that the generated products pin.
expo_ios_require_maestro() {
  local installer="$EXPO_IOS_QA_SCRIPTS/install-maestro.sh"
  local pinned installed
  pinned="$(bash "$installer" version)"
  installed="$(MAESTRO_CLI_NO_ANALYTICS=1 maestro --version 2>/dev/null | tail -n 1 || true)"
  [[ "$installed" == "$pinned" ]] ||
    expo_ios_require "Maestro $pinned is required (found ${installed:-none}); fix: bash $installer, then add ~/.maestro/bin to PATH"
}

# Fails, and keeps the report in the artifacts, when the app crashed since the launch.
expo_ios_check_crashes() {
  python3 "$EXPO_IOS_QA_SCRIPTS/ios-app-crashes.py" "$HOME/Library/Logs/DiagnosticReports" \
    "$app_id" "$simulator_udid" "$artifacts/launched" "$artifacts"
}

expo_ios_cleanup() {
  local status=$?
  trap - EXIT
  if [[ -n "$metro_pid" ]]; then kill -- "-$metro_pid" 2>/dev/null || true; fi
  if [[ -n "$simulator_udid" ]]; then
    if ((status != 0)); then
      xcrun simctl io "$simulator_udid" screenshot "$artifacts/failure.png" >/dev/null 2>&1 || true
      if [[ -f "$artifacts/launched" ]]; then expo_ios_check_crashes || true; fi
    fi
    xcrun simctl shutdown "$simulator_udid" >/dev/null 2>&1 || true
    xcrun simctl delete "$simulator_udid" >/dev/null 2>&1 || true
  fi
  exit "$status"
}

# Arguments: the workspace packages the app links with file: dependencies.
expo_ios_prepare() {
  expo_prepare_example "$repo_dir" "$example_dir" "$@"
  CI=1 corepack pnpm --dir "$example_dir" exec expo prebuild --clean --platform ios --no-install
  (cd "$example_dir/ios" && pod install)
}

# Without a runtime argument, simctl picks the newest one that supports the device type.
expo_ios_boot() {
  simulator_udid="$(xcrun simctl create "baukit-conformance-$$" "${BAUKIT_IOS_DEVICE_TYPE:-iPhone 17}")"
  xcrun simctl bootstatus "$simulator_udid" -b
}

expo_ios_build() {
  local workspace
  workspace="$(find "$example_dir/ios" -maxdepth 1 -name '*.xcworkspace' -print -quit)"
  [[ -n "$workspace" ]] || expo_ios_require "Expo did not produce an Xcode workspace"
  xcodebuild \
    -workspace "$workspace" \
    -scheme "$(basename "$workspace" .xcworkspace)" \
    -configuration Debug \
    -sdk iphonesimulator \
    -derivedDataPath "$example_dir/ios-build" \
    ARCHS="$(uname -m)" \
    CODE_SIGNING_ALLOWED=NO \
    build 2>&1 | tee "$artifacts/xcodebuild.log"
}

expo_ios_install() {
  local app
  app="$(find "$example_dir/ios-build/Build/Products/Debug-iphonesimulator" -maxdepth 1 -name '*.app' -print -quit)"
  [[ -n "$app" ]] || expo_ios_require "xcodebuild did not produce a Simulator app"
  xcrun simctl install "$simulator_udid" "$app"
}

# iOS shows the notification prompt once per app, so a second answer needs an erased Simulator.
expo_ios_reset() {
  xcrun simctl shutdown "$simulator_udid"
  xcrun simctl erase "$simulator_udid"
  xcrun simctl bootstatus "$simulator_udid" -b
  expo_ios_install
}

expo_ios_start_metro() {
  if curl --silent --output /dev/null "http://127.0.0.1:$METRO_PORT/status"; then
    expo_ios_require "Port $METRO_PORT is in use, and the debug app loads its JavaScript from it"
  fi
  # Job control gives Metro a process group of its own, which the cleanup stops.
  set -m
  CI=1 corepack pnpm --dir "$example_dir" exec expo start --dev-client --port "$METRO_PORT" >"$artifacts/metro.log" 2>&1 &
  metro_pid=$!
  set +m
  expo_await_metro
  expo_ios_build_bundle
}

# The first boot of a Simulator leaves a small Mac too busy to bundle before the app gives up.
# Building the bundle the app asks for puts it in Metro's memory.
expo_ios_build_bundle() {
  local query="platform=ios&dev=true&lazy=true&minify=false&inlineSourceMap=false&modulesOnly=false"
  query+="&runModule=true&excludeSource=true&sourcePaths=url-server&app=$app_id"
  if ! curl --fail --silent --show-error --max-time "$BUNDLE_SECONDS" --output /dev/null \
    "http://127.0.0.1:$METRO_PORT/.expo/.virtual-metro-entry.bundle?$query"; then
    cat "$artifacts/metro.log" >&2
    expo_ios_require "Metro did not build the app's JavaScript"
  fi
}

expo_ios_result_path() {
  local container
  container="$(xcrun simctl get_app_container "$simulator_udid" "$app_id" data)" || return 1
  printf '%s/%s\n' "$container" "$RESULT_FILE"
}

# Removes the result of an earlier launch. Crash reports count from here on.
expo_ios_expect_result() {
  local path
  xcrun simctl terminate "$simulator_udid" "$app_id" >/dev/null 2>&1 || true
  path="$(expo_ios_result_path)" || return 1
  rm -f "$path" || return 1
  : > "$artifacts/result.txt"
  : > "$artifacts/launched"
}

expo_ios_launch() {
  expo_ios_expect_result
  xcrun simctl launch "$simulator_udid" "$app_id"
}

# Arguments: the flow, the answer and an empty directory for Maestro's log.
expo_ios_run_flow() {
  expo_ios_expect_result || return 1
  MAESTRO_CLI_NO_ANALYTICS=1 MAESTRO_DRIVER_STARTUP_TIMEOUT="$DRIVER_START_MILLISECONDS" \
    maestro --device "$simulator_udid" test --debug-output "$3" --env "ANSWER=$2" "$1"
}

# Arguments: the directory of Maestro's log and the text to count in it.
expo_ios_count_in_maestro_log() {
  cat "$1"/.maestro/tests/*/maestro.log 2>/dev/null | grep -cF "$2" || true
}

# Launches the app with a flow that taps a button of a system prompt. The flow may repeat the tap, and
# Maestro prints each step once, so the taps are counted in its log. A screenshot that XCTest does not
# finish ends Maestro's driver, which no retry inside the flow survives. Only then, and only before a
# tap, the flow runs once more.
expo_ios_launch_and_answer() {
  local flow="$1" answer="$2" output taps flow_status=0
  output="$(mktemp -d "$artifacts/maestro-XXXXXX")"
  expo_ios_run_flow "$flow" "$answer" "$output" || flow_status=$?
  taps="$(expo_ios_count_in_maestro_log "$output" "$TAP_LOG_TEXT")"
  if ((flow_status != 0 && taps == 0 && $(expo_ios_count_in_maestro_log "$output" "$DEAD_DRIVER_LOG_TEXT") > 0)); then
    echo "Maestro's driver died before a tap on '$answer'. The flow runs once more on an erased Simulator" >&2
    expo_ios_reset
    output="$(mktemp -d "$artifacts/maestro-XXXXXX")"
    flow_status=0
    expo_ios_run_flow "$flow" "$answer" "$output" || flow_status=$?
    taps="$(expo_ios_count_in_maestro_log "$output" "$TAP_LOG_TEXT")"
  fi
  if ((taps > 0)); then
    echo "Tapped '$answer' $taps time(s), $((taps - 1)) repeat(s)"
  else
    echo "Maestro's log has no tap on '$answer'" >&2
  fi
  if ((flow_status != 0 || taps == 0)); then
    # An app that fails before the flow finds its button has already written the reason.
    expo_ios_read_result "$artifacts/result.txt"
    cat "$artifacts/result.txt" >&2
    return 1
  fi
}

# The file does not exist until the app finishes.
expo_ios_read_result() {
  local path
  path="$(expo_ios_result_path)" || exit 1
  if [[ -f "$path" ]]; then cp "$path" "$1"; fi
  expo_ios_check_crashes || exit 1
}

# Arguments: the failure marker, then every marker this launch must report.
expo_ios_await_markers() {
  expo_await_markers expo_ios_read_result "$artifacts/result.txt" "$@"
}
