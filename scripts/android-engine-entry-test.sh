#!/usr/bin/env bash
# Usage: android-engine-entry-test.sh google|apksim [APK]
#        android-engine-entry-test.sh build
# Says for each thing the mobile tests need from an Android engine whether the engine can do it.
# `build` builds the APK of the test and prints its path. The other two build it when no APK is
# given. apksim needs BAUKIT_ENGINE_ENTRY_CGROUP_PARENT, the slice that its container runs in.
set -euo pipefail

readonly CONTAINER_CPUS=4
readonly CONTAINER_MEMORY=6g
readonly APP_SERVER_PORT=18080
readonly FLOW_SECONDS=420
readonly APP_ID=dev.baukit.deviceconformance
readonly CHECKS=(
  timers
  animation-frames
  text-input
  open-link
  back
  airplane-mode
  restart-with-data
  restart-without-data
  sqlite
  hermes-vectors
  local-notifications
  endless-spinner
)
readonly DECIDING_CHECKS=(timers animation-frames)
readonly APKSIM_TEXT_REASON="apksim breaks characters above U+FFFF between the app and Expo modules"
readonly APKSIM_TEXT_RESULT="app: GET /result?sqlite failed: Error: \
record prefix is exact and keeps the order of all IDs: The local database contains an invalid record.; \
record prefix that ends with the last character: The local database contains an invalid record."

scripts="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$scripts/.." && pwd)"
apksim_image="$repo/templates/mobile/mobile/scripts/qa/android-apksim-image.sh"
example="$repo/examples/expo-device-conformance"
flows="$example/maestro/engine"
built_apk="$example/artifacts/engine-entry.apk"
# shellcheck source=scripts/own-session.sh
source "$scripts/own-session.sh"

usage() {
  sed -n '2,3s/^# //p' "${BASH_SOURCE[0]}" >&2
  exit 2
}

fail() {
  echo "engine-entry: $1" >&2
  exit "${2:-1}"
}

build_apk() {
  # shellcheck source=scripts/expo-android-conformance.sh
  source "$scripts/expo-android-conformance.sh"
  export BAUKIT_QA_ANDROID_ENGINE=google
  expo_conformance_packages device
  expo_android_init "$example" "$APP_ID"
  expo_android_prepare "${EXPO_CONFORMANCE_PACKAGES[@]}"
  local main="$example/android/app/src/main"
  mkdir -p "$main/assets"
  CI=1 corepack pnpm --dir "$example" exec expo export:embed --platform android --dev false --minify false \
    --entry-file src/engine-entry/index.ts \
    --bundle-output "$main/assets/index.android.bundle" --assets-dest "$main/res"
  NODE_ENV=production expo_android_assemble
  rm -f "$main/assets/index.android.bundle"
  mv "$example/android/app/build/outputs/apk/debug/app-debug.apk" "$built_apk"
  echo "$built_apk"
}

# A signal can stop the script at once. It would have to wait for a command in the foreground.
run_stoppable() {
  local status=0
  "$@" &
  running=$!
  wait "$running" || status=$?
  running=""
  return "$status"
}

build_in_own_session() {
  local log="$results/build.log"
  apk="$built_apk"
  echo "engine-entry: building $apk, output in $log"
  rm -f "$apk"
  if ! run_stoppable setsid bash "$scripts/android-engine-entry-test.sh" build >"$log" 2>&1 || [[ ! -f "$apk" ]]; then
    tail -n 40 "$log" >&2
    fail "the APK did not build"
  fi
}

start_google() {
  # shellcheck source=scripts/expo-android-conformance.sh
  source "$scripts/expo-android-conformance.sh"
  expo_android_init "$example" "$APP_ID"
  has_emulator=1
  end_on_signals
  expo_android_boot
  expo_adb install -r "$apk"
}

flow_on_google() {
  exec python3 "$scripts/engine_entry_server.py" "$2" --device "$android_serial" --device-port "$APP_SERVER_PORT" \
    --limit "$FLOW_SECONDS" -- "$maestro" --device "$android_serial" test "$flows/$1.yaml"
}

start_apksim() {
  container="baukit-engine-entry-$$-$(date +%s%N)"
  docker run --detach --init --name "$container" --hostname localhost --network none \
    --cgroup-parent "$BAUKIT_ENGINE_ENTRY_CGROUP_PARENT" \
    --cpus "$CONTAINER_CPUS" --memory "$CONTAINER_MEMORY" --memory-swap "$CONTAINER_MEMORY" \
    --volume "$apk:/test/app.apk:ro" \
    --volume "$flows:/test/flows:ro" \
    --volume "$scripts:/test/scripts:ro" \
    --workdir /tmp --entrypoint sleep "$image" infinity >/dev/null
  bash "$repo/templates/mobile/mobile/scripts/qa/android-apksim-wifi.sh" \
    "$container" "$image" --cgroup-parent "$BAUKIT_ENGINE_ENTRY_CGROUP_PARENT"
}

flow_on_apksim() {
  exec docker exec "$container" env PYTHONDONTWRITEBYTECODE=1 \
    python3 /test/scripts/engine_entry_server.py "$2" --port "$APP_SERVER_PORT" --limit "$FLOW_SECONDS" -- \
    apksim maestro /test/app.apk "/test/flows/$1.yaml"
}

stop_apksim() {
  in_own_session docker rm --force --volumes "$container" "$container-wifi" >/dev/null 2>&1 || true
}

finish() {
  trap '' HUP INT TERM
  if [[ -n "$running" ]]; then
    kill -- "-$running" 2>/dev/null || kill "$running" 2>/dev/null || true
    wait "$running" 2>/dev/null || true
  fi
  if [[ -n "$container" ]]; then stop_apksim; fi
  local status=0
  if [[ -n "$has_emulator" ]]; then expo_android_cleanup || status=$?; fi
  echo "$engine_line"
  return "$status"
}

end_on_signals() {
  trap finish EXIT
  trap 'finish || true; trap - EXIT; exit 129' HUP
  trap 'finish || true; trap - EXIT; exit 130' INT
  trap 'finish || true; trap - EXIT; exit 143' TERM
}

record() { echo "$1" | tee -a "$results/results.txt"; }

last_result() { grep -F "app: GET /result?" "$1" | tail -n 1 || true; }

run_check() {
  local check="$1" server=answering log="$results/$1.log"
  [[ "$check" != endless-spinner ]] || server=silent
  if run_stoppable "flow_on_$engine" "$check" "$server" >"$log" 2>&1; then
    if [[ "$engine:$check" == apksim:sqlite ]]; then
      failed+=("$check")
      record "FAIL $check (passes now, so remove its known failure: $APKSIM_TEXT_REASON)"
    else
      passed+=("$check")
      record "PASS $check"
    fi
  elif [[ "$engine:$check" == apksim:sqlite && "$(last_result "$log")" == *"$APKSIM_TEXT_RESULT" ]]; then
    known+=("$check")
    record "KNOWN $check ($APKSIM_TEXT_REASON, log $log)"
  else
    failed+=("$check")
    record "FAIL $check (log $log)"
  fi
}

report() {
  local check broken=()
  for check in "${DECIDING_CHECKS[@]}"; do
    [[ " ${failed[*]-} " != *" $check "* ]] || broken+=("$check")
  done
  record "$engine: ${#passed[@]} of ${#CHECKS[@]} checks passed, failed: ${failed[*]:-none}, known failures: ${known[*]:-none}"
  record "The deciding checks are ${DECIDING_CHECKS[*]}, failed: ${broken[*]:-none}"
  if [[ -n "${BAUKIT_GATE_TEST_REPORT_DIR:-}" ]]; then
    mkdir -p "$BAUKIT_GATE_TEST_REPORT_DIR"
    cp "$results/results.txt" "$BAUKIT_GATE_TEST_REPORT_DIR/engine-entry.txt"
    echo "$engine_line" > "$BAUKIT_GATE_TEST_REPORT_DIR/android-engine.txt"
  fi
}

engine="${1:-}"
case "$engine:$#" in
  build:1)
    build_apk
    exit
    ;;
  google:[12] | apksim:[12]) ;;
  *) usage ;;
esac

if [[ "$engine" == google ]]; then
  maestro="$(command -v maestro || true)"
  [[ -n "$maestro" ]] || fail "Maestro is required, install it with templates/mobile/mobile/scripts/qa/install-maestro.sh"
  export BAUKIT_QA_ANDROID_ENGINE=google
  engine_line="$(bash "$repo/templates/mobile/mobile/scripts/qa/android.sh" version)"
else
  : "${BAUKIT_ENGINE_ENTRY_CGROUP_PARENT:?names the slice that the apksim container runs in}"
  engine_line="qa: Android engine apksim $(bash "$apksim_image" version)"
fi
apk="${2:-}"
[[ -z "$apk" || -f "$apk" ]] || fail "there is no APK at $apk" 2
[[ -z "$apk" ]] || apk="$(readlink -f "$apk")"
[[ "$engine" == google ]] || image="$(bash "$apksim_image" require)"

echo "$engine_line"
results="$example/artifacts/engine-entry/$engine"
rm -rf "$results"
mkdir -p "$results"
echo "$engine_line" > "$results/results.txt"
running=""
container=""
has_emulator=""
passed=()
failed=()
known=()
end_on_signals
[[ -n "$apk" ]] || build_in_own_session
"start_$engine"
for check in "${CHECKS[@]}"; do run_check "$check"; done
report
((${#failed[@]} == 0))
