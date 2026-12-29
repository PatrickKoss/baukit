#!/usr/bin/env bash
# Runs the app on apksim, in a container without a network. A relay in a second container takes
# connections to the test services, and to nothing else. Both carry a label with a key of this
# checkout, so `start`, `boot` and `stop` find what a killed run left. Both end on their own too.
set -euo pipefail

apksim_version=0.109.0
apksim_image="ghcr.io/aglose/apksim:$apksim_version@sha256:ad9f0f5b9ed614f973fedb362cb98e87bb9efb13c47a89011eb89847084b6997"
container_cpus=4
container_memory=4g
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

run_relay_side() {
  local side="$1" name="$2"
  shift 2
  docker run --detach --rm --init --name "$name" --label "$owner" \
    --user "$(id -u):$(id -g)" --env HOME=/tmp \
    --cap-drop ALL --security-opt no-new-privileges --pids-limit "$container_pids" \
    ${BAUKIT_QA_APKSIM_CGROUP_PARENT:+--cgroup-parent "$BAUKIT_QA_APKSIM_CGROUP_PARENT"} \
    --volume "$engine_dir/relay:/qa/relay" \
    --volume "$scripts/android-apksim-relay.py:/qa/relay.py:ro" \
    "$@" --entrypoint python3 "$apksim_image" \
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

clean_up_after_failure() {
  local status=$?
  ((status == 0)) || stop_device || true
  exit "$status"
}

boot_device() {
  require_docker
  stop_device
  mkdir -p "$engine_dir/relay" "$engine_dir/app"
  name_containers
  trap clean_up_after_failure EXIT
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 143' TERM
  remove_containers
  read_hooks
  ports=("$api_port" "${qa_reverse_ports[@]}"{% if context.auth_enabled %} "$keycloak_port"{% endif %})
  run_relay_side host "$device-relay" --network host \
    --cpus "$relay_cpus" --memory "$relay_memory" --memory-swap "$relay_memory"
  run_relay_side device "$device" --network none --hostname localhost \
    --cpus "$container_cpus" --memory "$container_memory" --memory-swap "$container_memory" \
    --volume "$engine_dir/app:/qa/app:ro"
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
    >"$engine_dir/app.log" 2>&1 || {
    tail -n 40 "$engine_dir/app.log" >&2
    echo "qa: the app drew no first frame on apksim $apksim_version; see $engine_dir/app.log" >&2
    exit 1
  }
  echo "qa: the app starts on apksim in $device"
}

print_log() {
  require_device
  [[ "$1" == "$device" ]] || { echo "usage: $0 logs $device" >&2; exit 2; }
  [[ -f "$engine_dir/app.log" ]] || { echo "qa: the app has not started on $device yet" >&2; exit 1; }
  cat "$engine_dir/app.log"
}

case "${1:-}" in
  version) echo "$apksim_version" ;;
  image) echo "$apksim_image" ;;
  start)
    boot_device
    bash "$scripts/services.sh" start
    install_app
    ;;
  boot) boot_device ;;
  install) install_app ;;
  serial)
    require_device
    echo "$device"
    ;;
  logs) print_log "${2:-}" ;;
  stop) stop_device ;;
  *) echo "usage: $0 start|boot|install|serial|logs DEVICE|stop|version|image" >&2; exit 2 ;;
esac
