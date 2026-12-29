#!/bin/sh
set -eu

: "${KEYCLOAK_ADMIN_USERNAME:?Set KEYCLOAK_ADMIN_USERNAME for the disposable test realm}"
: "${KEYCLOAK_ADMIN_PASSWORD:?Set KEYCLOAK_ADMIN_PASSWORD for the disposable test realm}"
: "${KEYCLOAK_TEST_USERNAME:?Set KEYCLOAK_TEST_USERNAME for the disposable test user}"
: "${KEYCLOAK_TEST_PASSWORD:?Set KEYCLOAK_TEST_PASSWORD for the disposable test user}"

compose_for() {
  compose_project=$1
  compose_image=$2
  shift 2
  KEYCLOAK_IMAGE="$compose_image" docker compose \
    -f compose.yaml -f "$theme_compose" -p "$compose_project" "$@"
}

# Outside the process group of the script, because the docker client stops at a signal such as the
# next Ctrl-C even when its parent ignores it, see
# https://pkg.go.dev/os/signal#hdr-Default_behavior_of_signals_in_Go_programs
compose_down() (
  spawn_pgrp env KEYCLOAK_IMAGE="$2" docker compose \
    -f compose.yaml -f "$theme_compose" -p "$1" down --volumes --remove-orphans
)

spawn_pgrp() {
  exec python3 -c 'import os, sys; os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])' "$@"
}

verify_mount_readonly() {
  keycloak_container=$(compose_for "$1" "$2" ps -q keycloak)
  docker inspect "$keycloak_container" | python3 -c '
import json
import sys

mounts = json.load(sys.stdin)[0]["Mounts"]
theme = next((mount for mount in mounts if mount["Destination"] == "/opt/keycloak/themes"), None)
if theme is None or theme["RW"]:
    raise SystemExit("Keycloak theme mount is missing or writable")
'
}

run_browser() {
  if [ -n "${KEYCLOAK_BROWSER_RUNNER:-}" ]; then
    set -- "$KEYCLOAK_BROWSER_RUNNER" --port "${KEYCLOAK_BASE_URL##*:}" -- "$@"
  fi
  "$@"
}

run_suite_for() {
  suite_version=$1
  suite_project=$2
  suite_image=$3
  suite_binding_file=$4
  verify_mount_readonly "$suite_project" "$suite_image"
  keycloak_binding=$(compose_for "$suite_project" "$suite_image" port keycloak 8080)
  printf '%s\n' "$keycloak_binding" > "$suite_binding_file"
  export KEYCLOAK_BASE_URL="http://$keycloak_binding"
  export KEYCLOAK_VERSION="$suite_version"
  export KEYCLOAK_REALM="{{ context.app_name }}"
  export KEYCLOAK_CLIENT_ID="{{ context.app_name }}-web"
  export KEYCLOAK_LOGIN_THEME="{{ context.login_theme }}"
  run_browser node scripts/keycloak-theme.browser.mjs
  printf 'PASS Keycloak %s browser suite\n' "$suite_version"
}

if [ "${1:-}" = "--run-suite" ]; then
  theme_compose=$2
  run_suite_for "$3" "$4" "$5" "$6"
  exit 0
fi

theme_compose=$(mktemp)
work_dir=$(mktemp -d)
cat > "$theme_compose" <<'YAML'
services:
  keycloak:
    environment:
      KC_BOOTSTRAP_ADMIN_USERNAME: "${KEYCLOAK_ADMIN_USERNAME-}"
      KC_BOOTSTRAP_ADMIN_PASSWORD: "${KEYCLOAK_ADMIN_PASSWORD-}"
      KC_HOSTNAME: !reset null
      KC_HOSTNAME_BACKCHANNEL_DYNAMIC: !reset null
      JAVA_OPTS_KC_HEAP: "-Xms128m -Xmx512m"
      JAVA_OPTS_APPEND: "-XX:ActiveProcessorCount=2"
    cpus: 2
    mem_limit: 1g
    ports: !override
      - "127.0.0.1::8080"
YAML

free_other_host_ports() {
  compose_for "$project_26_8_4" "$image_26_8_4" config --format json keycloak \
    > "$work_dir/services.json"
  python3 -c '
import json
import sys

for name, service in json.load(sys.stdin)["services"].items():
    if name != "keycloak" and service.get("ports"):
        print(f"  {json.dumps(name)}:\n    ports: !reset []")
' < "$work_dir/services.json" >> "$theme_compose"
}

run_id="$$-$(od -An -N4 -tx1 /dev/urandom | tr -d '[:space:]')"
project_26_7_5="{{ context.app_name }}-keycloak-theme-$run_id-26-7-5"
project_26_8_4="{{ context.app_name }}-keycloak-theme-$run_id-26-8-4"
image_26_7_5="quay.io/keycloak/keycloak:26.7.5@sha256:37dbaf6f0722c9ec246335f36e1ef8b2e6cb960f7c27e0d8c615121a3d475a85"
image_26_8_4="quay.io/keycloak/keycloak:26.8.4@sha256:d6fa62cdbf02f731d58ecc23d26dc90d3696a7bd839d6452189ad19b454bb165"
active_versions=""
child_pids=""
ended_pid=""

down_version() {
  case "$1" in
    26.7.5)
      if ! compose_down "$project_26_7_5" "$image_26_7_5" >/dev/null; then
        echo "Keycloak theme test: the compose project $project_26_7_5 was not removed" >&2
        return 1
      fi
      ;;
    26.8.4)
      if ! compose_down "$project_26_8_4" "$image_26_8_4" >/dev/null; then
        echo "Keycloak theme test: the compose project $project_26_8_4 was not removed" >&2
        return 1
      fi
      ;;
  esac
}

cleanup() {
  cleanup_status=0
  [ "${!:-}" = "$ended_pid" ] || child_pids="$child_pids $!"
  for pid in $child_pids; do
    kill -TERM "-$pid" 2>/dev/null || true
    kill -TERM "$pid" 2>/dev/null || true
  done
  if [ -n "$child_pids" ]; then
    wait_tries=0
    while [ "$wait_tries" -lt 50 ]; do
      alive=0
      for pid in $child_pids; do
        if kill -0 "$pid" 2>/dev/null; then
          alive=1
          break
        fi
      done
      [ "$alive" -eq 0 ] && break
      sleep 0.1
      wait_tries=$((wait_tries + 1))
    done
    for pid in $child_pids; do
      kill -KILL "-$pid" 2>/dev/null || true
      kill -KILL "$pid" 2>/dev/null || true
    done
  fi
  for pid in $child_pids; do
    wait "$pid" 2>/dev/null || true
  done
  child_pids=""
  for version in $active_versions; do
    if ! down_version "$version"; then
      cleanup_status=1
    fi
  done
  active_versions=""
  return "$cleanup_status"
}

finish() {
  trap '' HUP INT TERM
  status=$1
  if ! cleanup; then
    [ "$status" -ne 0 ] || status=1
  fi
  rm -f "$theme_compose"
  rm -rf "$work_dir"
  trap - EXIT
  exit "$status"
}
trap 'finish "$?"' EXIT
trap 'finish 129' HUP
trap 'finish 130' INT
trap 'finish 143' TERM

free_other_host_ports

active_versions="26.7.5 26.8.4"

spawn_pgrp env KEYCLOAK_IMAGE="$image_26_7_5" bash scripts/docker-retry.sh docker compose \
  -f compose.yaml -f "$theme_compose" -p "$project_26_7_5" \
  up -d --wait keycloak >"$work_dir/up-26-7-5.log" 2>&1 &
pid_up_7=$!
child_pids=$pid_up_7
spawn_pgrp env KEYCLOAK_IMAGE="$image_26_8_4" bash scripts/docker-retry.sh docker compose \
  -f compose.yaml -f "$theme_compose" -p "$project_26_8_4" \
  up -d --wait keycloak >"$work_dir/up-26-8-4.log" 2>&1 &
pid_up_8=$!
child_pids="$pid_up_7 $pid_up_8"

up_status=0
status_7=0
wait "$pid_up_7" || status_7=$?
status_8=0
wait "$pid_up_8" || status_8=$?
child_pids=""
ended_pid=$!
if [ "$status_7" -ne 0 ]; then
  cat "$work_dir/up-26-7-5.log" >&2
  up_status=$status_7
fi
if [ "$status_8" -ne 0 ]; then
  cat "$work_dir/up-26-8-4.log" >&2
  [ "$up_status" -ne 0 ] || up_status=$status_8
fi
if [ "$up_status" -ne 0 ]; then
  exit "$up_status"
fi

spawn_pgrp sh "$0" --run-suite "$theme_compose" "26.7.5" "$project_26_7_5" "$image_26_7_5" "$work_dir/binding-26-7-5" >"$work_dir/suite-26-7-5.log" 2>&1 &
pid_suite_7=$!
child_pids=$pid_suite_7
spawn_pgrp sh "$0" --run-suite "$theme_compose" "26.8.4" "$project_26_8_4" "$image_26_8_4" "$work_dir/binding-26-8-4" >"$work_dir/suite-26-8-4.log" 2>&1 &
pid_suite_8=$!
child_pids="$pid_suite_7 $pid_suite_8"

suite_status=0
status_7=0
wait "$pid_suite_7" || status_7=$?
status_8=0
wait "$pid_suite_8" || status_8=$?
child_pids=""
ended_pid=$!

cat "$work_dir/suite-26-7-5.log"
cat "$work_dir/suite-26-8-4.log"
if [ "$status_7" -ne 0 ]; then
  suite_status=$status_7
fi
if [ "$status_8" -ne 0 ]; then
  [ "$suite_status" -ne 0 ] || suite_status=$status_8
fi
if [ "$suite_status" -ne 0 ]; then
  exit "$suite_status"
fi

if [ -n "${KEYCLOAK_KEEP_26_8_4_INFO:-}" ]; then
  active_versions="26.8.4"
  if ! down_version 26.7.5; then
    exit 1
  fi
  kept_compose="${KEYCLOAK_KEEP_26_8_4_INFO}.compose.yaml"
  cp "$theme_compose" "$kept_compose"
  binding_8=$(cat "$work_dir/binding-26-8-4")
  cat > "$KEYCLOAK_KEEP_26_8_4_INFO" <<EOF
KEYCLOAK_26_8_4_URL=http://$binding_8
KEYCLOAK_26_8_4_PROJECT=$project_26_8_4
KEYCLOAK_26_8_4_IMAGE=$image_26_8_4
KEYCLOAK_26_8_4_COMPOSE=$kept_compose
EOF
  active_versions=""
fi
