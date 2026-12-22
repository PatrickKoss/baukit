#!/usr/bin/env bash
# Stops the emulator that a conformance run left. Arguments: its pid file, its AVD and the file that
# says the run used containers. That file is named like the session in their label.
set -euo pipefail

term_seconds=30
kill_seconds=10
docker_seconds=60
pid="$(cat "$1" 2>/dev/null)" || pid=""
avd="$2"
containers="${3:-}"

run_docker() { timeout "$docker_seconds" docker "$@"; }

list_containers() {
  local listing
  listing="$(run_docker ps --all --quiet --filter "label=baukit.emulator-session=${containers##*/}")" ||
    return 1
  ids=()
  [[ -z "$listing" ]] || mapfile -t ids <<<"$listing"
}

stop_containers() {
  local -a ids
  list_containers || return 1
  ((${#ids[@]} == 0)) || run_docker stop -t "$kill_seconds" "${ids[@]}" >/dev/null || true
  list_containers || return 1
  ((${#ids[@]} == 0)) || run_docker rm --force "${ids[@]}" >/dev/null || true
  list_containers || return 1
  ((${#ids[@]} == 0)) || { echo "Emulator containers still run: ${ids[*]}" >&2; return 1; }
  rm -f "$containers"
}

if [[ -n "$containers" && -e "$containers" ]] && ! stop_containers; then
  echo "Stop them with: docker rm --force \$(docker ps -aq --filter" \
    "label=baukit.emulator-session=${containers##*/})" >&2
  exit 1
fi
[[ "$pid" =~ ^[1-9][0-9]*$ ]] || exit 0

runs_avd() { [[ " $(ps -ww -o args= -p "$pid") " == *" -avd $avd "* ]]; }

ends_after() {
  local deadline=$((SECONDS + $2))
  runs_avd || return 0
  kill "-$1" "$pid" 2>/dev/null || true
  while runs_avd; do
    ((SECONDS < deadline)) || return 1
    sleep 0.2
  done
}

ends_after TERM "$term_seconds" || ends_after KILL "$kill_seconds"
