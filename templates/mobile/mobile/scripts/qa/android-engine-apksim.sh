#!/usr/bin/env bash
# Runs the app on apksim, in a container without a way out. A relay in a second container takes
# connections to the test services, and to nothing else. Both carry a label with a key of this
# checkout, so `start`, `boot` and `stop` find what a killed run left. Both end on their own too.
set -euo pipefail

container_cpus=4
container_memory=6g
relay_cpus=1
relay_memory=128m
container_pids=2048
container_seconds=21600
ready_seconds=30
removal_seconds=30
app_start_seconds=180
label=dev.baukit.qa.apksim

scripts="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$scripts/../../.." && pwd)"
mobile="$root/mobile"
state_dir="${BAUKIT_QA_STATE_DIR:-$mobile/.qa}"
engine_dir="$state_dir/apksim"
app_log="$engine_dir/app.log"
debug_dir="$mobile/maestro-debug"
apksim_version="$(bash "$scripts/android-apksim-image.sh" version)"

name_containers() {
  local key
  key="$(cd "$state_dir" && pwd -P | sha256sum | cut -c1-12)"
  owner="$label=$key"
  device="baukit-apksim-$key"
}

require_docker() {
  [[ "$(uname -s)" == Linux ]] || {
    echo "qa: the Android engine apksim needs Linux, because its relay uses the network of the Docker host" >&2
    exit 2
  }
  command -v docker >/dev/null || { echo "qa: the Android engine apksim needs docker" >&2; exit 1; }
}

owned_containers() { docker ps --all --quiet --filter "label=$owner"; }

remove_containers() {
  local deadline=$((SECONDS + removal_seconds)) found
  while found="$(owned_containers)" && [[ -n "$found" ]]; do
    ((SECONDS < deadline)) || return 1
    xargs docker rm --force --volumes >/dev/null <<<"$found" || sleep 0.2
  done
  owned_containers >/dev/null
}

stop_device() {
  [[ -d "$engine_dir" ]] || return 0
  require_docker
  name_containers
  remove_containers || {
    echo "qa: could not remove the apksim containers with the label $owner; $engine_dir was kept" >&2
    return 1
  }
  rm -rf "$engine_dir"
}

read_hooks() {
  local default_variant local_hooks="$scripts/local.sh"
  default_variant="$(python3 "$scripts/default-build-variant.py" "$mobile/package.json")"
  qa_apk_variant="${BAUKIT_QA_APK_VARIANT:-$default_variant}"
  qa_apk_path=""
  qa_reverse_ports=()
  api_port="${BAUKIT_QA_API_PORT:-{{ context.qa_ports.api }}}"
{% if context.auth_enabled %}  keycloak_port="${BAUKIT_QA_KEYCLOAK_PORT:-{{ context.qa_ports.keycloak }}}"
{% endif %}  qa_build_apk() { bash "$scripts/build-android.sh"; }
  # shellcheck source=/dev/null
  [[ ! -f "$local_hooks" ]] || source "$local_hooks"
}

# Rootless Docker maps root in the container to the user who runs it; another user there could not
# write the checkout.
container_user() {
  local security
  security="$(docker info --format '{% raw %}{{json .SecurityOptions}}{% endraw %}')"
  if [[ "$security" == *rootless* ]]; then echo 0:0; else echo "$(id -u):$(id -g)"; fi
}

run_relay_side() {
  local side="$1" name="$2"
  shift 2
  docker run --detach --rm --init --name "$name" --label "$owner" \
    --user "$user" --env HOME=/tmp \
    --cap-drop ALL --security-opt no-new-privileges --pids-limit "$container_pids" \
    ${BAUKIT_QA_APKSIM_CGROUP_PARENT:+--cgroup-parent "$BAUKIT_QA_APKSIM_CGROUP_PARENT"} \
    --volume "$engine_dir/relay:/qa/relay" \
    --volume "$scripts/android-apksim-relay.py:/qa/relay.py:ro" \
    "$@" --entrypoint python3 "$image" \
    /qa/relay.py "$side" /qa/relay "$container_seconds" "${ports[@]}" >/dev/null
}

is_running() { [[ -n "$(docker ps --quiet --filter "label=$owner" --filter "name=^$1\$")" ]]; }

await_relay() {
  local deadline=$((SECONDS + ready_seconds))
  until [[ -e "$engine_dir/relay/host.ready" && -e "$engine_dir/relay/device.ready" ]]; do
    if ((SECONDS >= deadline)) || ! is_running "$device" || ! is_running "$device-relay"; then
      echo "qa: the apksim containers did not start listening on ports ${ports[*]}" >&2
      return 1
    fi
    sleep 0.2
  done
}

stop_in_own_session() { setsid --wait bash "$scripts/android-engine-apksim.sh" stop || true; }

clean_up_after_failure() {
  local status=$?
  trap '' HUP INT TERM
  ((status == 0)) || stop_in_own_session
  exit "$status"
}

clean_up_and_exit() {
  trap '' HUP INT TERM
  trap - EXIT
  stop_in_own_session
  exit "$1"
}

boot_device() {
  local image user
  local -a flows=()
  require_docker
  stop_device
  user="$(container_user)"
  image="$(bash "$scripts/android-apksim-image.sh" require)"
  mkdir -p "$engine_dir/relay" "$engine_dir/app" "$debug_dir"
  [[ ! -d "$mobile/.maestro" ]] || flows=(--volume "$mobile/.maestro:$mobile/.maestro:ro")
  name_containers
  trap clean_up_after_failure EXIT
  trap 'clean_up_and_exit 129' HUP
  trap 'clean_up_and_exit 130' INT
  trap 'clean_up_and_exit 143' TERM
  remove_containers
  read_hooks
  ports=("$api_port" "${qa_reverse_ports[@]}"{% if context.auth_enabled %} "$keycloak_port"{% endif %})
  run_relay_side host "$device-relay" --network host \
    --cpus "$relay_cpus" --memory "$relay_memory" --memory-swap "$relay_memory"
  run_relay_side device "$device" --network none --hostname localhost \
    --cpus "$container_cpus" --memory "$container_memory" --memory-swap "$container_memory" \
    --volume "$engine_dir/app:/qa/app:ro" \
    --volume "$scripts/android-apksim-flow.sh:/qa/flow.sh:ro" \
    --volume "$debug_dir:$debug_dir" "${flows[@]}"
  bash "$scripts/android-apksim-wifi.sh" "$device" "$image" --label "$owner" \
    ${BAUKIT_QA_APKSIM_CGROUP_PARENT:+--cgroup-parent "$BAUKIT_QA_APKSIM_CGROUP_PARENT"}
  await_relay
  echo "qa: apksim runs in $device"
}

require_device() {
  [[ -d "$engine_dir" ]] || { echo "qa: apksim does not run; start it with '$scripts/android.sh boot'" >&2; exit 1; }
  require_docker
  name_containers
  if ! is_running "$device" || ! is_running "$device-relay"; then
    echo "qa: the apksim containers of this checkout are gone; start them with '$scripts/android.sh boot'" >&2
    exit 1
  fi
}

find_apk() {
  read_hooks
  [[ "$qa_apk_variant" =~ ^(release|debug)$ ]] || { echo "qa: qa_apk_variant must be release or debug" >&2; exit 2; }
  [[ -n "$qa_apk_path" ]] || qa_apk_path="$mobile/android/app/build/outputs/apk/$qa_apk_variant/app-$qa_apk_variant.apk"
}

install_app() {
  require_device
  find_apk
  [[ "${BAUKIT_QA_SKIP_BUILD:-0}" == 1 ]] || qa_build_apk
  [[ -f "$qa_apk_path" ]] || { echo "qa: missing $qa_apk_path; run 'make qa-android-build'" >&2; exit 1; }
  cp "$qa_apk_path" "$engine_dir/app/next.apk"
  mv "$engine_dir/app/next.apk" "$engine_dir/app/app.apk"
  docker exec --env APKSIM_HOME=/tmp/apksim --env APKSIM_LOGCAT=1 "$device" \
    timeout "$app_start_seconds" apksim --headless --exit-after-first-frame /qa/app/app.apk \
    >"$app_log" 2>&1 || {
    tail -n 40 "$app_log" >&2
    echo "qa: the app drew no first frame on apksim $apksim_version; see $app_log" >&2
    exit 1
  }
  echo "qa: the app starts on apksim in $device"
}

print_log() {
  require_device
  [[ "$1" == "$device" ]] || { echo "usage: $0 logs $device" >&2; exit 2; }
  [[ -f "$app_log" ]] || { echo "qa: the app has not started on $device yet" >&2; exit 1; }
  cat "$app_log"
}

open_log() {
  require_device
  echo "--------- apksim $apksim_version" >"$app_log"
  echo "apksim $apksim_version has no browser"
}

check_log() {
  cp "$app_log" "$1"
  python3 "$scripts/android-app-log.py" --apksim "$1" "$2"
}

stop_flow() { docker exec "$device" bash /qa/flow.sh stop || true; }

stop_flow_and_exit() {
  trap '' HUP INT TERM
  stop_flow
  exit "$1"
}

print_flow_failure() {
  local flow="$1" log_start="$2" output
  output="$(tail -c "+$((log_start + 1))" "$app_log" | grep -v '^[VDIWEF]/' | tail -n 40 || true)"
  [[ -z "$output" ]] || echo "$output" >&2
}

run_flow() {
  local flow="${!#}" argument previous="" report="" log_start status=0
  local container_report="$debug_dir/.apksim-report"
  local -a options=()
  [[ "$1" == test ]] || { echo "usage: $0 maestro DEVICE test [ARGUMENT...] FLOW" >&2; exit 2; }
  for argument in "${@:2:$#-2}"; do
    if [[ "$previous" == --output ]]; then
      report="$argument"
      options+=("$container_report")
    elif [[ "$argument" == --output=* ]]; then
      report="${argument#--output=}"
      options+=("--output=$container_report")
    else
      options+=("$argument")
    fi
    previous="$argument"
  done
  require_device
  touch "$app_log"
  log_start="$(wc -c <"$app_log")"
  rm -f "$container_report"
  trap 'stop_flow_and_exit 129' HUP
  trap 'stop_flow_and_exit 130' INT
  trap 'stop_flow_and_exit 143' TERM
  docker exec --workdir "$mobile" --env APKSIM_HOME=/tmp/apksim --env APKSIM_LOGCAT=1 "$device" \
    setsid --wait bash /qa/flow.sh run "$flow" "${options[@]}" 2>>"$app_log" &
  wait "$!" || status=$?
  trap - HUP INT TERM
  if [[ -n "$report" && -f "$container_report" ]]; then
    mkdir -p "$(dirname "$report")"
    mv "$container_report" "$report"
  fi
  ((status == 0)) || print_flow_failure "$flow" "$log_start"
  exit "$status"
}

case "${1:-}" in
  version) echo "$apksim_version" ;;
  start)
    boot_device
    bash "$scripts/services.sh" start
    install_app
    ;;
  boot) boot_device ;;
  install) install_app ;;
  serial | devices)
    require_device
    echo "$device"
    ;;
  keyboard | unready | follow-log | processes) ;;
  attached | connect | await) require_device ;;
  open-log) open_log ;;
  check-log) check_log "$3" "$4" ;;
  maestro) run_flow "${@:3}" ;;
  logs) print_log "${2:-}" ;;
  stop) stop_device ;;
  *) echo "usage: $0 ACTION; android.sh lists the actions" >&2; exit 2 ;;
esac
