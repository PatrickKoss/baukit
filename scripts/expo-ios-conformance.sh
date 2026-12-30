# Shared steps for the Expo iOS Simulator conformance apps under examples/.
# Source it from a run script, then call expo_ios_init first.
# Written to run under macOS stock /bin/bash (Bash 3.2) without Homebrew bash.
# shellcheck shell=bash

RESULT_SECONDS="${BAUKIT_IOS_RESULT_SECONDS:-480}"
RESULT_FILE=Documents/conformance-result.txt
METRO_PORT=8081
BUNDLE_SECONDS=600
# Right after the first boot a hosted Mac needs more than the 2 minutes Maestro allows its driver.
DRIVER_START_MILLISECONDS=600000
TAP_LOG_TEXT='Try tapping at ('
DEAD_DRIVER_LOG_TEXT='Device unreachable while processing'
CCACHE_IOS_SLOPPINESS="clang_index_store,file_stat_matches,include_file_ctime,include_file_mtime,ivfsoverlay,pch_defines,modules,system_headers,time_macros"
EXPO_IOS_SCRIPTS="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
EXPO_IOS_QA_SCRIPTS="$EXPO_IOS_SCRIPTS/../templates/mobile/mobile/scripts/qa"
# shellcheck source=scripts/expo-conformance.sh
source "$EXPO_IOS_SCRIPTS/expo-conformance.sh"

expo_ios_require() {
  echo "$1" >&2
  exit 1
}

expo_ios_has_prebuilt_app() {
  local app="${BAUKIT_IOS_PREBUILT_APP:-}"
  app="${app%/}"
  [[ -n "$app" && -d "$app" && -f "$app/Info.plist" ]]
}

expo_ios_ccache_enabled() {
  [[ -z "${BAUKIT_NO_CCACHE:-}" ]] && command -v ccache >/dev/null 2>&1
}

expo_ios_sh_quote() {
  printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}

# Arguments: the example directory and the bundle id.
expo_ios_init() {
  example_dir="$1"
  app_id="$2"
  local tool
  [[ "$(uname -s)" == Darwin ]] || expo_ios_require "The iOS Simulator requires macOS and Xcode"
  for tool in xcrun python3 corepack; do
    command -v "$tool" >/dev/null || expo_ios_require "$tool is required"
  done
  if ! expo_ios_has_prebuilt_app; then
    for tool in xcodebuild pod; do
      command -v "$tool" >/dev/null || expo_ios_require "$tool is required"
    done
  fi
  repo_dir="$(cd "$example_dir/../.." && pwd)"
  artifacts="$example_dir/artifacts"
  ios_derived_data="${BAUKIT_IOS_DERIVED_DATA:-$example_dir/ios-build}"
  export RCT_USE_PREBUILT_RNCORE="${RCT_USE_PREBUILT_RNCORE:-1}"
  export RCT_USE_RN_DEP="${RCT_USE_RN_DEP:-1}"
  export EXPO_USE_PRECOMPILED_MODULES="${EXPO_USE_PRECOMPILED_MODULES:-1}"
  mkdir -p "$artifacts"
  rm -f "$artifacts/launched"
  : > "$artifacts/metro.log"
  : > "$artifacts/result.txt"
  simulator_udid=""
  simulator_booted=0
  built_app_path=""
  trap 'expo_ios_cleanup "$?"' EXIT
  trap 'expo_ios_cleanup 129' HUP
  trap 'expo_ios_cleanup 130' INT
  trap 'expo_ios_cleanup 143' TERM
}

expo_ios_require_maestro() {
  local installer="$EXPO_IOS_QA_SCRIPTS/install-maestro.sh"
  local pinned installed
  pinned="$(bash "$installer" version)"
  installed="$(MAESTRO_CLI_NO_ANALYTICS=1 maestro --version 2>/dev/null | tail -n 1 || true)"
  [[ "$installed" == "$pinned" ]] ||
    expo_ios_require "Maestro $pinned is required (found ${installed:-none}); fix: bash $installer, then add ~/.maestro/bin to PATH"
}

expo_ios_check_crashes() {
  python3 "$EXPO_IOS_QA_SCRIPTS/ios-app-crashes.py" "$HOME/Library/Logs/DiagnosticReports" \
    "$app_id" "$simulator_udid" "$artifacts/launched" "$artifacts"
}

expo_ios_cleanup() {
  trap '' HUP INT TERM
  local status=$1 metro_pid
  metro_pid=$(jobs -p)
  if [[ -n "$metro_pid" ]]; then
    kill -- "-$metro_pid" 2>/dev/null || true
    wait "$metro_pid" 2>/dev/null || true
  fi
  if [[ -n "$simulator_udid" ]]; then
    if ((status != 0)); then
      if ((simulator_booted != 0)); then
        xcrun simctl io "$simulator_udid" screenshot "$artifacts/failure.png" >/dev/null 2>&1 || true
      fi
      if [[ -f "$artifacts/launched" ]]; then expo_ios_check_crashes || true; fi
    fi
    xcrun simctl shutdown "$simulator_udid" >/dev/null 2>&1 || true
    xcrun simctl delete "$simulator_udid" >/dev/null 2>&1 || true
  fi
  trap - EXIT
  exit "$status"
}

expo_ios_configure_ccache() {
  xcode_ccache_args=()
  if ! expo_ios_ccache_enabled; then
    return 0
  fi
  local wrapper_dir="$artifacts/ccache-wrappers"
  mkdir -p "$wrapper_dir"
  export CCACHE_DIR="${CCACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/baukit/ccache}"
  export CCACHE_BASEDIR="${CCACHE_BASEDIR:-$repo_dir}"
  export CCACHE_MAXSIZE="${CCACHE_MAXSIZE:-1G}"
  export CCACHE_SLOPPINESS="$CCACHE_IOS_SLOPPINESS"
  export CCACHE_DEPEND=1
  export CCACHE_FILECLONE=1
  export CCACHE_INODECACHE=1
  export USE_CCACHE=1
  mkdir -p "$CCACHE_DIR"
  local q_dir q_base q_max q_slop
  q_dir="$(expo_ios_sh_quote "$CCACHE_DIR")"
  q_base="$(expo_ios_sh_quote "$CCACHE_BASEDIR")"
  q_max="$(expo_ios_sh_quote "$CCACHE_MAXSIZE")"
  q_slop="$(expo_ios_sh_quote "$CCACHE_SLOPPINESS")"
  cat >"$wrapper_dir/cc" <<EOF
#!/bin/sh
export CCACHE_DIR=$q_dir
export CCACHE_BASEDIR=$q_base
export CCACHE_MAXSIZE=$q_max
export CCACHE_SLOPPINESS=$q_slop
export CCACHE_DEPEND=1
export CCACHE_FILECLONE=1
export CCACHE_INODECACHE=1
exec ccache clang "\$@"
EOF
  cat >"$wrapper_dir/cxx" <<EOF
#!/bin/sh
export CCACHE_DIR=$q_dir
export CCACHE_BASEDIR=$q_base
export CCACHE_MAXSIZE=$q_max
export CCACHE_SLOPPINESS=$q_slop
export CCACHE_DEPEND=1
export CCACHE_FILECLONE=1
export CCACHE_INODECACHE=1
exec ccache clang++ "\$@"
EOF
  chmod +x "$wrapper_dir/cc" "$wrapper_dir/cxx"
  xcode_ccache_args=(
    "CC=$wrapper_dir/cc"
    "CXX=$wrapper_dir/cxx"
  )
}

expo_ios_prebuild_hash() {
  python3 - "$example_dir" \
    "${RCT_USE_PREBUILT_RNCORE:-}" \
    "${RCT_USE_RN_DEP:-}" \
    "${EXPO_USE_PRECOMPILED_MODULES:-}" \
    "${USE_CCACHE:-}" \
    "${APP_VARIANT:-}" <<'PYHASH'
import hashlib
import sys
from pathlib import Path

project = Path(sys.argv[1])
digest = hashlib.sha256()
for label, value in (
    ("prebuilt_rncore", sys.argv[2]),
    ("rn_dep", sys.argv[3]),
    ("precompiled_modules", sys.argv[4]),
    ("use_ccache", sys.argv[5]),
    ("app_variant", sys.argv[6]),
):
    digest.update(f"{label}={value}\0".encode())

candidates: list[Path] = []
for name in ("app.json", "package.json", "pnpm-lock.yaml", "privacy-manifest.json", "eas.json"):
    candidate = project / name
    if candidate.is_file():
        candidates.append(candidate)
for candidate in sorted(project.glob("app.config.*")):
    if candidate.is_file():
        candidates.append(candidate)
product_ts = project / "src/product.ts"
if product_ts.is_file():
    candidates.append(product_ts)
for directory in ("plugins", "assets"):
    base = project / directory
    if base.is_dir():
        candidates.extend(sorted(path for path in base.rglob("*") if path.is_file()))

seen: set[Path] = set()
for path in candidates:
    resolved = path.resolve()
    if resolved in seen:
        continue
    seen.add(resolved)
    rel = path.relative_to(project) if path.is_relative_to(project) else path
    digest.update(str(rel).encode() + b"\0")
    digest.update(path.read_bytes() + b"\0")

print(digest.hexdigest())
PYHASH
}

# Arguments: the workspace packages the app links with file: dependencies.
expo_ios_prepare() {
  expo_prepare_example "$repo_dir" "$example_dir" "$@"
  if expo_ios_has_prebuilt_app; then
    echo "Using prebuilt iOS app ${BAUKIT_IOS_PREBUILT_APP%/}; skipping prebuild and pod install"
    return 0
  fi
  expo_ios_configure_ccache
  local prebuild_hash prebuild_hash_file workspace
  prebuild_hash="$(expo_ios_prebuild_hash)"
  prebuild_hash_file="$example_dir/ios/.baukit-prebuild.sha256"
  workspace="$(find "$example_dir/ios" -maxdepth 1 -name '*.xcworkspace' -print -quit 2>/dev/null || true)"
  if [[ "${BAUKIT_IOS_FORCE_PREBUILD:-0}" != 1 \
    && -n "$workspace" \
    && -f "$prebuild_hash_file" \
    && "$(<"$prebuild_hash_file")" == "$prebuild_hash" \
    && -f "$example_dir/ios/Podfile.lock" \
    && -f "$example_dir/ios/Pods/Manifest.lock" ]] \
    && cmp -s "$example_dir/ios/Podfile.lock" "$example_dir/ios/Pods/Manifest.lock"; then
    echo "Skipping expo prebuild and pod install (native inputs unchanged: ${prebuild_hash:0:12})"
    return 0
  fi
  rm -f "$prebuild_hash_file"
  CI=1 corepack pnpm --dir "$example_dir" exec expo prebuild --clean --platform ios --no-install
  (cd "$example_dir/ios" && pod install)
  mkdir -p "$example_dir/ios"
  printf '%s\n' "$prebuild_hash" > "$prebuild_hash_file"
}

expo_ios_start_simulator() {
  simulator_udid="$(xcrun simctl create "baukit-conformance-$$" "${BAUKIT_IOS_DEVICE_TYPE:-iPhone 17}")"
  xcrun simctl boot "$simulator_udid"
}

expo_ios_await_simulator() {
  [[ -n "$simulator_udid" ]] || expo_ios_start_simulator
  xcrun simctl bootstatus "$simulator_udid" -b
  simulator_booted=1
}

expo_ios_boot() {
  expo_ios_start_simulator
  expo_ios_await_simulator
}

expo_ios_build() {
  if expo_ios_has_prebuilt_app; then
    built_app_path="${BAUKIT_IOS_PREBUILT_APP%/}"
    return 0
  fi
  local workspace app save_target
  workspace="$(find "$example_dir/ios" -maxdepth 1 -name '*.xcworkspace' -print -quit)"
  [[ -n "$workspace" ]] || expo_ios_require "Expo did not produce an Xcode workspace"
  expo_ios_configure_ccache
  xcodebuild \
    -workspace "$workspace" \
    -scheme "$(basename "$workspace" .xcworkspace)" \
    -configuration Debug \
    -sdk iphonesimulator \
    -derivedDataPath "$ios_derived_data" \
    ARCHS="$(uname -m)" \
    ONLY_ACTIVE_ARCH=YES \
    CODE_SIGNING_ALLOWED=NO \
    COMPILER_INDEX_STORE_ENABLE=NO \
    DEBUG_INFORMATION_FORMAT=dwarf \
    ${xcode_ccache_args[@]+"${xcode_ccache_args[@]}"} \
    build 2>&1 | tee "$artifacts/xcodebuild.log"
  if expo_ios_ccache_enabled; then
    ccache -s || true
  fi
  app="$(find "$ios_derived_data/Build/Products/Debug-iphonesimulator" -maxdepth 1 -name '*.app' -print -quit)"
  [[ -n "$app" ]] || expo_ios_require "xcodebuild did not produce a Simulator app"
  built_app_path="$app"
  if [[ -n "${BAUKIT_IOS_SAVE_APP_TO:-}" ]]; then
    save_target="${BAUKIT_IOS_SAVE_APP_TO%/}"
    rm -rf "$save_target"
    mkdir -p "$(dirname "$save_target")"
    cp -R "$app" "$save_target"
  fi
}

expo_ios_install() {
  local app="${built_app_path:-}"
  if [[ -z "$app" ]]; then
    if expo_ios_has_prebuilt_app; then
      app="${BAUKIT_IOS_PREBUILT_APP%/}"
    else
      app="$(find "$ios_derived_data/Build/Products/Debug-iphonesimulator" -maxdepth 1 -name '*.app' -print -quit)"
    fi
  fi
  [[ -n "$app" ]] || expo_ios_require "xcodebuild did not produce a Simulator app"
  xcrun simctl install "$simulator_udid" "$app"
}

expo_ios_clear_notification_state() {
  local plist="$HOME/Library/Developer/CoreSimulator/Devices/$simulator_udid/data/Library/BulletinBoard/SectionInfo.plist"
  if [[ -f "$plist" ]]; then
    python3 - "$plist" "$app_id" <<'PY' || true
import plistlib
import sys
from pathlib import Path

path = Path(sys.argv[1])
bundle_id = sys.argv[2]
raw = path.read_bytes()
data = plistlib.loads(raw)
if isinstance(data, dict) and bundle_id in data:
    del data[bundle_id]
    fmt = plistlib.FMT_BINARY if raw.startswith(b"bplist") else plistlib.FMT_XML
    path.write_bytes(plistlib.dumps(data, fmt=fmt))
PY
  fi
  xcrun simctl spawn "$simulator_udid" launchctl kickstart -k system/com.apple.usernoted >/dev/null 2>&1 || true
}

expo_ios_reset() {
  xcrun simctl terminate "$simulator_udid" "$app_id" >/dev/null 2>&1 || true
  xcrun simctl uninstall "$simulator_udid" "$app_id"
  expo_ios_clear_notification_state
  expo_ios_install
}

expo_ios_hard_reset() {
  xcrun simctl shutdown "$simulator_udid"
  xcrun simctl erase "$simulator_udid"
  xcrun simctl bootstatus "$simulator_udid" -b
  simulator_booted=1
  expo_ios_install
}

expo_ios_start_metro() {
  if curl --silent --output /dev/null "http://127.0.0.1:$METRO_PORT/status"; then
    expo_ios_require "Port $METRO_PORT is in use, and the debug app loads its JavaScript from it"
  fi
  set -m
  CI=1 corepack pnpm --dir "$example_dir" exec expo start --dev-client --port "$METRO_PORT" >"$artifacts/metro.log" 2>&1 &
  set +m
  expo_await_metro
  expo_ios_build_bundle
}

# The first boot of a Simulator leaves a small Mac too busy to bundle before the app gives up.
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

expo_ios_maestro_supports_no_reinstall() {
  MAESTRO_CLI_NO_ANALYTICS=1 maestro test --help 2>/dev/null | grep -Fq -- '--no-reinstall-driver'
}

# Arguments: the flow, the answer, an empty directory for Maestro's log, and optional "reuse-driver".
expo_ios_run_flow() {
  local flow="$1" answer="$2" output="$3" reuse_driver="${4:-}"
  local extra_args=()
  if [[ "$reuse_driver" == reuse-driver ]] && expo_ios_maestro_supports_no_reinstall; then
    extra_args+=(--no-reinstall-driver)
  fi
  expo_ios_expect_result || return 1
  MAESTRO_CLI_NO_ANALYTICS=1 MAESTRO_DRIVER_STARTUP_TIMEOUT="$DRIVER_START_MILLISECONDS" \
    maestro --device "$simulator_udid" test \
    ${extra_args[@]+"${extra_args[@]}"} \
    --debug-output "$output" --env "ANSWER=$answer" "$flow"
}

expo_ios_count_in_maestro_log() {
  cat "$1"/.maestro/tests/*/maestro.log 2>/dev/null | grep -cF "$2" || true
}

expo_ios_explain_dead_driver() {
  local session
  for session in "$1"/.maestro/tests/*/; do
    python3 "$EXPO_IOS_QA_SCRIPTS/maestro-dead-driver.py" "$session" >/dev/null || true
  done
  memory_pressure -Q >&2 2>/dev/null || true
}

# A screenshot that XCTest does not finish ends Maestro's driver, which no retry inside the flow
# survives. Only then, and only before a tap, the flow runs once more on an erased Simulator.
expo_ios_launch_and_answer() {
  local flow="$1" answer="$2" reuse_driver="${3:-}"
  local output taps flow_status=0 dead_driver=0
  output="$(mktemp -d "$artifacts/maestro-XXXXXX")"
  expo_ios_run_flow "$flow" "$answer" "$output" "$reuse_driver" || flow_status=$?
  taps="$(expo_ios_count_in_maestro_log "$output" "$TAP_LOG_TEXT")"
  dead_driver="$(expo_ios_count_in_maestro_log "$output" "$DEAD_DRIVER_LOG_TEXT")"
  if ((flow_status != 0 && taps == 0 && dead_driver > 0)); then
    echo "Maestro's driver died before a tap on '$answer'. The flow runs once more on an erased Simulator" >&2
    expo_ios_explain_dead_driver "$output"
    expo_ios_hard_reset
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
    expo_ios_read_result "$artifacts/result.txt"
    cat "$artifacts/result.txt" >&2
    return 1
  fi
}

expo_ios_read_result() {
  local path
  path="$(expo_ios_result_path)" || exit 1
  if [[ -f "$path" ]]; then cp "$path" "$1"; fi
  expo_ios_check_crashes || exit 1
}

expo_ios_await_markers() {
  expo_await_markers expo_ios_read_result "$artifacts/result.txt" "$@"
}

expo_ios_run_device() {
  local dir="$1"
  local fail_marker="BAUKIT_DEVICE_CONFORMANCE_FAIL"
  local flow="$dir/maestro/answer-prompt.yaml"

  expo_conformance_packages device
  expo_ios_init "$dir" dev.baukit.deviceconformance
  expo_ios_require_maestro
  expo_ios_start_simulator
  expo_ios_prepare "${EXPO_CONFORMANCE_PACKAGES[@]}"
  expo_ios_build
  expo_ios_start_metro
  expo_ios_await_simulator
  expo_ios_install

  expo_ios_launch_and_answer "$flow" Allow
  expo_ios_await_markers "$fail_marker" \
    BAUKIT_HERMES_VECTORS_PASS \
    BAUKIT_SQLITE_CONFORMANCE_PASS \
    BAUKIT_NOTIFICATIONS_GRANTED_PASS
  cp "$artifacts/result.txt" "$artifacts/result-granted.txt"

  expo_ios_reset
  # Maestro reads the text as a pattern, and the iOS button has a typographic apostrophe.
  expo_ios_launch_and_answer "$flow" "Don.t Allow" reuse-driver
  expo_ios_await_markers "$fail_marker" \
    BAUKIT_HERMES_VECTORS_PASS \
    BAUKIT_NOTIFICATIONS_DENIED_PASS
  expo_record_device_counts "$artifacts/result-granted.txt" "$artifacts/result.txt"
}
