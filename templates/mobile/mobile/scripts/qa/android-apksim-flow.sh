#!/usr/bin/env bash
# Runs in the apksim container, because `docker exec` passes no signal on. `run` starts Maestro on
# the installed app, `stop` ends such a run with every process that it started.
set -euo pipefail

app=/qa/app/app.apk
group_file=/tmp/maestro-group
apksim_stop_seconds=5
stop_seconds=$((apksim_stop_seconds + 2))

stop_run() {
  local group deadline=$((SECONDS + stop_seconds))
  [[ -f "$group_file" ]] || return 0
  group="$(<"$group_file")"
  kill -TERM -- "-$group" 2>/dev/null || true
  while kill -0 -- "-$group" 2>/dev/null && ((SECONDS < deadline)); do sleep 0.1; done
  kill -KILL -- "-$group" 2>/dev/null || true
  rm -f "$group_file"
}

run() {
  local status=0
  stop_run
  echo "$$" >"$group_file"
  apksim maestro "$app" "$@" || status=$?
  rm -f "$group_file"
  return "$status"
}

case "${1:-}" in
  run) run "${@:2}" ;;
  stop) stop_run ;;
  *) echo "usage: $0 run FLOW [MAESTRO_TEST_ARGUMENT...]|stop" >&2; exit 2 ;;
esac
