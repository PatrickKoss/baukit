#!/usr/bin/env bash
# Usage: android-engine-entry-test.sh google|apksim [APK]
#        android-engine-entry-test.sh build
# Says for each thing the mobile tests need from an Android engine whether the engine can do it.
# `build` builds the APK of the test and prints its path. The other two build it when no APK is
# given. apksim needs BAUKIT_ENGINE_ENTRY_CGROUP_PARENT, the slice that its container runs in.
set -euo pipefail

readonly APKSIM_VERSION=0.109.0
readonly APKSIM_IMAGE="ghcr.io/aglose/apksim:$APKSIM_VERSION@sha256:ad9f0f5b9ed614f973fedb362cb98e87bb9efb13c47a89011eb89847084b6997"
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
readonly SPINNER_ISSUE=https://github.com/aglose/apksim/issues/1272
readonly SPINNER_ERROR="Maestro instrumentation could not be initialized"

scripts="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$scripts/.." && pwd)"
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
  local maestro_home adb_file
  maestro_home="$(cd "$(dirname "$(readlink -f "$maestro")")/.." && pwd)"
  adb_file="$(command -v adb || echo "${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/Android/Sdk}}/platform-tools/adb")"
  adb_file="$(readlink -f "$adb_file")"
  [[ -x "$adb_file" ]] || fail "adb is required, on PATH or in the Android SDK"
  container="baukit-engine-entry-$$-$(date +%s%N)"
  mkdir "$results/image"
  cat > "$results/image/Dockerfile" <<DOCKERFILE
FROM $APKSIM_IMAGE
RUN apt-get update && apt-get install -y --no-install-recommends python3-grpcio && rm -rf /var/lib/apt/lists/*
ENV PATH="/opt/maestro/bin:\${PATH}" MAESTRO_CLI_NO_ANALYTICS=1 MAESTRO_CLI_ANALYSIS_NOTIFICATION_DISABLED=true
DOCKERFILE
  run_stoppable bash "$scripts/docker-retry.sh" docker buildx build --load --quiet --tag "$container" \
    "$results/image" >/dev/null
  docker run --detach --init --name "$container" --hostname localhost --network none \
    --cgroup-parent "$BAUKIT_ENGINE_ENTRY_CGROUP_PARENT" \
    --cpus "$CONTAINER_CPUS" --memory "$CONTAINER_MEMORY" --memory-swap "$CONTAINER_MEMORY" \
    --volume "$apk:/test/app.apk:ro" \
    --volume "$flows:/test/flows:ro" \
    --volume "$scripts:/test/scripts:ro" \
    --volume "$maestro_home/bin:/opt/maestro/bin:ro" \
    --volume "$maestro_home/lib:/opt/maestro/lib:ro" \
    --volume "$adb_file:/usr/local/bin/adb:ro" \
    --workdir /tmp --entrypoint sleep "$container" infinity >/dev/null
}

flow_on_apksim() {
  exec docker exec "$container" env PYTHONDONTWRITEBYTECODE=1 \
    python3 /test/scripts/engine_entry_server.py "$2" --port "$APP_SERVER_PORT" --limit "$FLOW_SECONDS" -- \
    apksim maestro /test/app.apk "/test/flows/$1.yaml"
}

stop_apksim() {
  in_own_session docker rm --force --volumes "$container" >/dev/null 2>&1 || true
  in_own_session docker image rm "$container" >/dev/null 2>&1 || true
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

run_check() {
  local check="$1" server=answering note="" log="$results/$1.log"
  [[ "$check" != endless-spinner ]] || server=silent
  if run_stoppable "flow_on_$engine" "$check" "$server" >"$log" 2>&1; then
    passed+=("$check")
    [[ "$engine:$check" != apksim:endless-spinner ]] || note=" (no longer fails, see $SPINNER_ISSUE)"
    record "PASS $check$note"
  elif [[ "$engine:$check" == apksim:endless-spinner ]] && grep -Fq "$SPINNER_ERROR" "$log"; then
    known+=("$check")
    record "FAIL $check (known, $SPINNER_ISSUE, log $log)"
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

maestro="$(command -v maestro || true)"
[[ -n "$maestro" ]] || fail "Maestro is required, install it with templates/mobile/mobile/scripts/qa/install-maestro.sh"
if [[ "$engine" == google ]]; then
  export BAUKIT_QA_ANDROID_ENGINE=google
  engine_line="$(bash "$repo/templates/mobile/mobile/scripts/qa/android.sh" version)"
else
  : "${BAUKIT_ENGINE_ENTRY_CGROUP_PARENT:?names the slice that the apksim container runs in}"
  engine_line="qa: Android engine apksim $APKSIM_VERSION"
fi
apk="${2:-}"
[[ -z "$apk" || -f "$apk" ]] || fail "there is no APK at $apk" 2
[[ -z "$apk" ]] || apk="$(readlink -f "$apk")"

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
