# Shared steps for the Expo device conformance apps under examples/.
# Source it from a run script, then call expo_android_init first.
# shellcheck shell=bash

BOOT_SECONDS=240
EMULATOR_EXIT_SECONDS=30
RESULT_SECONDS=240
# Bump when the saved quick-boot state changes; it keys the snapshot name.
EXPO_ANDROID_SNAPSHOT_SCHEMA=expo-2
# The apps' saveResult writes this file, relative to the app's data directory.
RESULT_FILE=files/conformance-result.txt
EXPO_ANDROID_SCRIPTS="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
EXPO_ANDROID_REPO="$(cd "$EXPO_ANDROID_SCRIPTS/.." && pwd)"
EXPO_ANDROID_QA="$EXPO_ANDROID_REPO/templates/mobile/mobile/scripts/qa"
EMULATOR_IMAGE=ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09
EMULATOR_HOST_LOCK_SCRIPT="$EXPO_ANDROID_QA/android-host-lock.py"
EMULATOR_HOST_LOCK="${XDG_CACHE_HOME:-$HOME/.cache}/baukit/android-emulators.lock"
# The keeper of a gate looks for containers only when the file of its session is here.
EMULATOR_CONTAINERS="${XDG_CACHE_HOME:-$HOME/.cache}/baukit/emulator-containers"
SNAPSHOT_LOCK_SECONDS=1800
# shellcheck source=scripts/expo-conformance.sh
source "$EXPO_ANDROID_SCRIPTS/expo-conformance.sh"

expo_android_init() {
  example_dir="$1"
  app_id="$2"
  repo_dir="$(cd "$example_dir/../.." && pwd)"
  ANDROID_SDK_ROOT="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/Android/Sdk}}"
  ANDROID_HOME="$ANDROID_SDK_ROOT"
  ANDROID_AVD_HOME="${ANDROID_AVD_HOME:-$HOME/.android/avd}"
  export ADB_LOCAL_TRANSPORT_MAX_PORT=5699
  export ANDROID_AVD_HOME ANDROID_HOME ANDROID_SDK_ROOT
  export PATH="$ANDROID_SDK_ROOT/cmdline-tools/latest/bin:$ANDROID_SDK_ROOT/emulator:$ANDROID_SDK_ROOT/platform-tools:$PATH"

  expo_android_choose_engine
  avd_name="${BAUKIT_ANDROID_AVD:-baukit-api-36}"
  METRO_PORT="${METRO_PORT:-8081}"
  if [[ ! "$METRO_PORT" =~ ^[1-9][0-9]{0,4}$ ]] || (( METRO_PORT > 65535 )); then
    echo "METRO_PORT must be an integer between 1 and 65535" >&2
    exit 1
  fi
  artifacts="$example_dir/artifacts"
  mkdir -p "$artifacts"
  : > "$artifacts/emulator.log"
  : > "$artifacts/emulator.pid"
  : > "$artifacts/metro.log"
  : > "$artifacts/logcat.txt"
  : > "$artifacts/result.txt"
  echo "$android_engine" > "$artifacts/android-engine.txt"
  if [[ -n "${BAUKIT_GATE_TEST_REPORT_DIR:-}" ]]; then
    mkdir -p "$BAUKIT_GATE_TEST_REPORT_DIR"
    cp "$artifacts/android-engine.txt" "$BAUKIT_GATE_TEST_REPORT_DIR/"
  fi

  android_serial="${ANDROID_SERIAL:-}"
  if [[ -n "$android_serial" && ! "$android_serial" =~ ^emulator-[0-9]+$ ]]; then
    echo "ANDROID_SERIAL must name an emulator, such as emulator-5554" >&2
    exit 1
  fi
  emulator_pid=""
  emulator_session="${BAUKIT_GATE_EMULATOR_SESSION:-run-$$-$(date +%s%N)}"
  metro_pid=""
  trap expo_android_cleanup EXIT
  trap 'expo_android_cleanup || true; trap - EXIT; exit 129' HUP
  trap 'expo_android_cleanup || true; trap - EXIT; exit 130' INT
  trap 'expo_android_cleanup || true; trap - EXIT; exit 143' TERM
}

expo_android_choose_engine() {
  local settings="$EXPO_ANDROID_REPO/scripts/ci-gate.toml" name
  name="$(bash "$EXPO_ANDROID_QA/android.sh" engine "$settings")" || exit
  if [[ "$name" != google ]]; then
    echo "The Expo device conformance cannot start the Android engine $name yet; use google" >&2
    exit 2
  fi
  android_engine="$(bash "$EXPO_ANDROID_QA/android.sh" version "$settings")" || exit
  echo "$android_engine" >&2
}

# A signal can arrive before the run keeps the pid of the job it just started. The emulator is the
# first job and Metro the second.
expo_android_keep_last_job() {
  local last_job=${!:-}
  if [[ -z "$emulator_pid" ]]; then
    emulator_pid=$last_job
  elif [[ -z "$metro_pid" && "$last_job" != "$emulator_pid" ]]; then
    metro_pid=$last_job
  fi
}

# Invoked indirectly by the traps.
# shellcheck disable=SC2329
expo_android_cleanup() {
  trap '' HUP INT TERM
  expo_android_keep_last_job
  # Metro has no group of its own until setsid ran.
  if [[ -n "$metro_pid" ]]; then
    kill -- "-$metro_pid" 2>/dev/null || kill "$metro_pid" 2>/dev/null || true
  fi
  if [[ -e "$EMULATOR_CONTAINERS/$emulator_session" ]]; then
    if [[ -n "$emulator_pid" ]]; then kill "$emulator_pid" 2>/dev/null || true; fi
    # The process that holds the host lock tries again once this run ended.
    expo_android_stop_containers "$emulator_session" || return 1
  elif [[ -n "$emulator_pid" ]]; then
    expo_adb emu kill >/dev/null 2>&1 || true
  fi
  if [[ -n "$emulator_pid" ]]; then expo_android_reap "$emulator_pid"; fi
  echo "$android_engine" >&2
  python3 "$EMULATOR_HOST_LOCK_SCRIPT" release "$EMULATOR_HOST_LOCK" "$example_dir"
}

# Argument: a session.
expo_android_stop_containers() {
  bash "$EXPO_ANDROID_SCRIPTS/expo-android-stop.sh" /dev/null "$avd_name" "$EMULATOR_CONTAINERS/$1"
}

# The host lock is held, so whatever another run left in a container belongs to nobody.
expo_android_stop_stale_containers() {
  local session
  mkdir -p "$EMULATOR_CONTAINERS"
  for session in "$EMULATOR_CONTAINERS"/*; do
    [[ ! -e "$session" ]] || expo_android_stop_containers "${session##*/}" || return
  done
}

expo_android_can_use_kvm() { [[ -r /dev/kvm && -w /dev/kvm ]]; }

expo_android_reap() {
  local pid="$1"
  local deadline=$((SECONDS + EMULATOR_EXIT_SECONDS))
  while kill -0 "$pid" 2>/dev/null && (( SECONDS < deadline )); do sleep 1; done
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
}

expo_adb() {
  adb -s "$android_serial" "$@"
}

# The host lock is held, so nobody else picks a port at the same time.
expo_android_pick_serial() {
  [[ -n "$android_serial" ]] && return 0
  local port
  port="$(python3 "$EXPO_ANDROID_QA/android-adb.py" --free-console-port)" || exit 1
  android_serial="emulator-$port"
}

# Arguments: the workspace packages the app links with file: dependencies.
expo_android_prepare() {
  case "${BAUKIT_ANDROID_PHASE:-all}" in
    run)
      if [[ ! -x "$example_dir/android/gradlew" ]]; then
        echo "Prepare the Android project before running device conformance" >&2
        return 1
      fi
      return 0
      ;;
    all|prepare) ;;
    *)
      echo "BAUKIT_ANDROID_PHASE must be all, prepare, or run" >&2
      return 2
      ;;
  esac

  "$repo_dir/scripts/android-sdk-setup.sh"
  expo_prepare_example "$repo_dir" "$example_dir" "$@"
  CI=1 corepack pnpm --dir "$example_dir" exec expo prebuild --clean --platform android
  if [[ "${BAUKIT_ANDROID_PHASE:-all}" == "prepare" ]]; then exit 0; fi
}

expo_android_drop_loaded_snapshot() {
  if (( loads_snapshot == 1 )); then
    rm -f "$snapshot_ready"
    echo "Removed the ready mark of snapshot $snapshot_name; the next run saves a new one" >&2
  fi
}

expo_android_wait_boot() {
  local boot_deadline=$((SECONDS + BOOT_SECONDS))
  until [[ "$(expo_adb get-state 2>/dev/null || true)" == "device" ]] && \
    [[ "$(expo_adb shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" == "1" ]]; do
    if ! kill -0 "$emulator_pid" 2>/dev/null; then
      echo "Android emulator exited before boot completed" >&2
      expo_android_drop_loaded_snapshot
      exit 1
    fi
    if (( SECONDS >= boot_deadline )); then
      echo "Android emulator did not finish booting" >&2
      expo_android_drop_loaded_snapshot
      exit 1
    fi
    sleep 2
  done
}

expo_android_wait_ready() {
  python3 "$EXPO_ANDROID_QA/android-adb.py" --wait-until-ready adb "$android_serial" \
    "$artifacts/android-health.log" || {
    echo "The system UI of $android_serial did not become ready after the boot" >&2
    expo_android_drop_loaded_snapshot
    exit 1
  }
}

# Arguments: the snapshot name.
expo_android_save_snapshot() {
  python3 "$EXPO_ANDROID_QA/android-adb.py" --settle adb "$android_serial" || exit 1
  python3 "$EXPO_ANDROID_QA/android-adb.py" --wait-for-idle adb "$android_serial" || {
    echo "The system UI of $android_serial did not become idle; not saving the snapshot" >&2
    exit 1
  }
  python3 "$EXPO_ANDROID_QA/android-adb.py" --check-health adb "$android_serial" \
    "$artifacts/android-health.log" || exit 1
  expo_adb logcat -b all -c || exit 1
  python3 "$EXPO_ANDROID_QA/android-adb.py" --save-snapshot adb "$android_serial" "$1" || exit 1
}

# Generated projects take the same lock, because every emulator on a host shares one adb server.
expo_android_acquire_host() {
  [[ "${BAUKIT_GATE_ANDROID_HOST_LOCK:-}" != held ]] || return 0
  printf 'exec bash %q %q %q %q\n' "$EXPO_ANDROID_SCRIPTS/expo-android-stop.sh" \
    "$artifacts/emulator.pid" "$avd_name" "$EMULATOR_CONTAINERS/$emulator_session" \
    > "$artifacts/android-env.sh"
  python3 "$EMULATOR_HOST_LOCK_SCRIPT" acquire "$EMULATOR_HOST_LOCK" "$$" "$example_dir" \
    "${BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS:-3600}" "$artifacts"
}

expo_android_boot() {
  expo_android_acquire_host
  expo_android_pick_serial
  export ANDROID_SERIAL="$android_serial"
  local renderer_dir="$artifacts/renderer"
  local avd_dir="$ANDROID_AVD_HOME/$avd_name.avd"
  local emulator_memory_mb="${BAUKIT_ANDROID_MEMORY_MB:-2048}"
  local emulator_cores="${BAUKIT_ANDROID_CORES:-2}"
  local guest_args=(-memory "$emulator_memory_mb" -cores "$emulator_cores" -gpu swiftshader_indirect -accel on)
  local snapshot_name
  snapshot_name="$(python3 "$EXPO_ANDROID_QA/android-adb.py" --snapshot-name \
    "$avd_dir/config.ini" "$ANDROID_SDK_ROOT" "$EXPO_ANDROID_SNAPSHOT_SCHEMA" "${guest_args[@]}")"
  local snapshot_ready="$avd_dir/$snapshot_name.ready"
  local snapshot_lock="$avd_dir/$snapshot_name.lock"
  local seed_snapshot=0
  local loads_snapshot=0
  local snapshot_lock_fd=""
  mkdir -p "$renderer_dir"
  printf '[Processor]\nThreadCount=2\n[Testing]\nDisableServer=1\n' > "$renderer_dir/SwiftShader.ini"

  local emulator_args=(
    -avd "$avd_name"
    -port "${android_serial#emulator-}"
    -no-window
    -no-audio
    -no-boot-anim
    -no-metrics
    -camera-back none
    -camera-front none
    "${guest_args[@]}"
  )

  if expo_android_can_use_kvm; then
    if [[ "${BAUKIT_CONFORMANCE_WIPE:-0}" == 1 ]]; then
      emulator_args+=(-no-snapshot -wipe-data)
    elif [[ -f "$snapshot_ready" ]]; then
      emulator_args+=(-snapshot "$snapshot_name" -no-snapshot-save)
    else
      mkdir -p "$avd_dir"
      exec {snapshot_lock_fd}>"$snapshot_lock"
      python3 "$EMULATOR_HOST_LOCK_SCRIPT" lock "$snapshot_lock_fd" "$snapshot_lock" \
        "$SNAPSHOT_LOCK_SECONDS"
      if [[ -f "$snapshot_ready" ]]; then
        exec {snapshot_lock_fd}>&-
        snapshot_lock_fd=""
        emulator_args+=(-snapshot "$snapshot_name" -no-snapshot-save)
      else
        seed_snapshot=1
        emulator_args+=(-no-snapshot-load -no-snapshot-save -wipe-data)
      fi
    fi
    (
      [[ -z "$snapshot_lock_fd" ]] || exec {snapshot_lock_fd}>&-
      cd "$renderer_dir" || exit
      export LP_NUM_THREADS=2
      exec bash "$EXPO_ANDROID_QA/android-emulator.sh" \
        "$ANDROID_SDK_ROOT/emulator/emulator" "${emulator_args[@]}"
    ) >"$artifacts/emulator.log" 2>&1 &
  elif command -v docker >/dev/null && docker info >/dev/null 2>&1; then
    if [[ "${BAUKIT_CONFORMANCE_WIPE:-0}" == 1 || ! -f "$snapshot_ready" ]]; then
      emulator_args+=(-no-snapshot -read-only)
    else
      emulator_args+=(-snapshot "$snapshot_name" -no-snapshot-save -read-only)
    fi
    docker image inspect "$EMULATOR_IMAGE" >/dev/null 2>&1 ||
      bash "$EXPO_ANDROID_SCRIPTS/docker-retry.sh" docker pull --quiet "$EMULATOR_IMAGE" >/dev/null
    # Some WSL/Linux hosts expose KVM without granting the current login group
    # access. A short-lived container keeps the current uid but selects KVM's
    # gid, avoiding chmod, setfacl, group edits, or other host-system mutation.
    # It outlives a killed docker client, so its label tells whose it is.
    expo_android_stop_stale_containers
    : > "$EMULATOR_CONTAINERS/$emulator_session"
    (
      exec bash "$EXPO_ANDROID_QA/android-emulator.sh" docker run --rm \
        --name "baukit-conformance-emulator-$emulator_session" \
        --label "baukit.emulator-session=$emulator_session" \
        --device /dev/kvm \
        --user "$(id -u):$(stat -c %g /dev/kvm)" \
        --network host \
        -v "$ANDROID_SDK_ROOT:$ANDROID_SDK_ROOT:ro" \
        -v "$HOME/.android:$HOME/.android" \
        -v "$renderer_dir:$renderer_dir:ro" \
        -v /usr/lib/x86_64-linux-gnu:/usr/lib/x86_64-linux-gnu:ro \
        -w "$renderer_dir" \
        -e HOME="$HOME" \
        -e LP_NUM_THREADS=2 \
        -e ANDROID_SDK_ROOT="$ANDROID_SDK_ROOT" \
        -e ANDROID_AVD_HOME="$ANDROID_AVD_HOME" \
        -e ANDROID_ADB_SERVER_PORT \
        "$EMULATOR_IMAGE" \
        "$ANDROID_SDK_ROOT/emulator/emulator" \
        "${emulator_args[@]}"
    ) >"$artifacts/emulator.log" 2>&1 &
  else
    echo "/dev/kvm is not accessible and no Docker fallback is available" >&2
    exit 1
  fi
  emulator_pid=$!
  echo "$emulator_pid" > "$artifacts/emulator.pid"
  [[ " ${emulator_args[*]} " != *" -snapshot "* ]] || loads_snapshot=1

  expo_android_wait_boot
  expo_android_wait_ready
  if (( seed_snapshot == 1 )); then
    expo_android_save_snapshot "$snapshot_name"
    touch "$snapshot_ready"
    python3 "$EXPO_ANDROID_QA/android-adb.py" --prune-snapshots "$avd_dir" "$snapshot_name" "$avd_name"
    if [[ -n "$snapshot_lock_fd" ]]; then
      exec {snapshot_lock_fd}>&-
      snapshot_lock_fd=""
    fi
  fi
}

expo_android_assemble() {
  local build_cache_init="$EXPO_ANDROID_QA/build-cache.init.gradle"
  local native_jobs_init="$EXPO_ANDROID_QA/native-jobs.init.gradle"
  local gradle_workers="${BAUKIT_QA_GRADLE_WORKERS:-2}"
  local native_jobs="${BAUKIT_QA_NATIVE_JOBS:-$gradle_workers}"
  local cache_root="${XDG_CACHE_HOME:-$HOME/.cache}/baukit"
  case "${BAUKIT_NO_CCACHE:-}" in
    1 | true | TRUE | yes | YES) ;;
    *)
      if command -v ccache >/dev/null 2>&1; then
        export CCACHE_DIR="${CCACHE_DIR:-$cache_root/ccache}"
        export CCACHE_BASEDIR="${CCACHE_BASEDIR:-$example_dir}"
        mkdir -p "$CCACHE_DIR"
      fi
      ;;
  esac
  local gradle_args=(
    "$example_dir/android/gradlew"
    -p "$example_dir/android"
    --no-daemon
    --stacktrace
    --warning-mode all
    --build-cache
    --init-script "$build_cache_init"
    "-Dorg.gradle.jvmargs=-Xmx4096m -XX:MaxMetaspaceSize=1536m -XX:+UseParallelGC -XX:ActiveProcessorCount=$gradle_workers"
    -Pkotlin.compiler.execution.strategy=in-process
    --max-workers "$gradle_workers"
  )
  if [[ -f "$native_jobs_init" ]]; then
    gradle_args+=(--init-script "$native_jobs_init")
  fi
  gradle_args+=(
    -PreactNativeDevServerIp=127.0.0.1
    "-PreactNativeArchitectures=${BAUKIT_ANDROID_ARCH:-x86_64}"
    assembleDebug
  )
  BAUKIT_QA_NATIVE_JOBS="$native_jobs" \
  JAVA_TOOL_OPTIONS="${JAVA_TOOL_OPTIONS:+$JAVA_TOOL_OPTIONS }--enable-native-access=ALL-UNNAMED" \
    "$EXPO_ANDROID_SCRIPTS/gradle-retry.sh" "$artifacts/assemble.log" \
    "${gradle_args[@]}"
  python3 "$EXPO_ANDROID_SCRIPTS/check-gradle-deprecations.py" --project "$example_dir" "$artifacts/assemble.log"
}

expo_android_install() {
  expo_android_assemble
  expo_adb install -r "$example_dir/android/app/build/outputs/apk/debug/app-debug.apk"
  expo_adb reverse tcp:8081 "tcp:$METRO_PORT"
  expo_adb shell "run-as $app_id sh -c 'mkdir -p shared_prefs && printf %s \"<?xml version=\\\"1.0\\\" encoding=\\\"utf-8\\\" standalone=\\\"yes\\\" ?><map><string name=\\\"debug_http_host\\\">localhost:8081</string></map>\" > shared_prefs/${app_id}_preferences.xml'"
}

expo_android_start_metro() {
  (
    exec env CI=1 setsid corepack pnpm --dir "$example_dir" exec expo start --dev-client --port "$METRO_PORT"
  ) >"$artifacts/metro.log" 2>&1 &
  metro_pid=$!
  expo_await_metro
}

expo_android_launch() {
  expo_adb shell am force-stop "$app_id"
  expo_adb shell run-as "$app_id" rm -f "$RESULT_FILE" || return 1
  expo_adb logcat -c
  local status=0
  expo_adb shell am start -n "$app_id/.MainActivity" -W >"$artifacts/launch.txt" 2>&1 || status=$?
  if ((status)) || grep -q '^Error' "$artifacts/launch.txt"; then
    cat "$artifacts/launch.txt" >&2
    echo "Could not start $app_id" >&2
    return 1
  fi
}

# The file does not exist until the app finishes.
expo_android_read_result() {
  expo_adb logcat -d -v threadtime > "$artifacts/logcat.txt"
  expo_adb exec-out run-as "$app_id" cat "$RESULT_FILE" > "$1" 2>/dev/null || true
}

# Arguments: the failure marker, then every marker this launch must report.
expo_android_await_markers() {
  expo_await_markers expo_android_read_result "$artifacts/result.txt" "$@"
}

expo_android_check_keyboard() {
  rm -rf "$artifacts/keyboard"
  mkdir -p "$artifacts/keyboard"
  python3 "$EXPO_ANDROID_SCRIPTS/expo_keyboard_probe.py" --artifacts "$artifacts/keyboard"
}

expo_android_run_device() {
  local dir="$1"
  local device_app_id="dev.baukit.deviceconformance"
  local permission="android.permission.POST_NOTIFICATIONS"
  local fail_marker="BAUKIT_DEVICE_CONFORMANCE_FAIL"

  expo_conformance_packages device
  expo_android_init "$dir" "$device_app_id"
  expo_android_prepare "${EXPO_CONFORMANCE_PACKAGES[@]}"
  expo_android_boot
  expo_android_install
  expo_android_start_metro

  expo_adb shell pm grant "$device_app_id" "$permission"
  expo_android_launch
  expo_android_await_markers "$fail_marker" \
    BAUKIT_HERMES_VECTORS_PASS \
    BAUKIT_SQLITE_CONFORMANCE_PASS \
    BAUKIT_NOTIFICATIONS_GRANTED_PASS
  cp "$artifacts/logcat.txt" "$artifacts/logcat-granted.txt"
  cp "$artifacts/result.txt" "$artifacts/result-granted.txt"

  # user-fixed makes the runtime request answer "denied" without showing a prompt.
  expo_adb shell am force-stop "$device_app_id"
  expo_adb shell pm revoke "$device_app_id" "$permission"
  expo_adb shell pm set-permission-flags "$device_app_id" "$permission" user-fixed
  expo_android_launch
  expo_android_await_markers "$fail_marker" \
    BAUKIT_HERMES_VECTORS_PASS \
    BAUKIT_NOTIFICATIONS_DENIED_PASS
  expo_record_device_counts "$artifacts/result-granted.txt" "$artifacts/result.txt"
  expo_android_check_keyboard
}
