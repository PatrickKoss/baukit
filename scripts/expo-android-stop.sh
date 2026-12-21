#!/usr/bin/env bash
# Stops the emulator that a killed conformance run left. Arguments: its pid file and its AVD.
set -euo pipefail

term_seconds=30
kill_seconds=10
pid="$(cat "$1" 2>/dev/null)" || exit 0
[[ "$pid" =~ ^[1-9][0-9]*$ ]] || exit 0
avd="$2"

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
