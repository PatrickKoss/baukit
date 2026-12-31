#!/usr/bin/env bash
# Starts the Prometheus and Loki images pinned in deploy/tools.toml and runs every tagged triage
# block of docs/runbooks (or the directories given) through their format_query APIs. Exits 1 when
# a block does not parse, 2 when docker is missing or a server does not come up.
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
# shellcheck source=scripts/own-session.sh
. "$repo_root/scripts/own-session.sh"
startup_attempts=60
run_id="baukit-runbook-queries-$$-$(od -An -N4 -tx1 /dev/urandom | tr -d '[:space:]')"

if [[ $# -eq 0 ]]; then
  set -- "$repo_root/docs/runbooks"
fi

command -v docker >/dev/null 2>&1 || {
  printf 'ERROR: runbook-queries runs Prometheus and Loki in Docker; docker is not on PATH\n' >&2
  exit 2
}

pinned_image() {
  local image
  image=$(python3 -c '
import sys, tomllib
with open(sys.argv[1], "rb") as manifest:
    print(tomllib.load(manifest)["images"][sys.argv[2]])
' "$repo_root/deploy/tools.toml" "$1")
  printf 'docker.io/%s@%s\n' "${image%%:*}" "${image##*@}"
}

clean_up() {
  trap '' HUP INT TERM
  in_own_session docker rm --force --volumes "$run_id-prometheus" "$run_id-loki" >/dev/null 2>&1 || true
}
clean_up_and_exit() {
  clean_up
  trap - EXIT
  exit "$1"
}
trap clean_up EXIT
trap 'clean_up_and_exit 129' HUP
trap 'clean_up_and_exit 130' INT
trap 'clean_up_and_exit 143' TERM

start() {
  local name=$1 image=$2 port=$3
  shift 3
  bash "$repo_root/scripts/docker-retry.sh" \
    docker run -d --rm --name "$run_id-$name" --label "baukit.runbook-queries=$$" \
    -p "127.0.0.1::$port" "$image" "$@" >/dev/null || return
  docker port "$run_id-$name" "$port/tcp" | head -n 1
}

wait_for() {
  local url=$1 attempt
  for ((attempt = 1; attempt <= startup_attempts; attempt++)); do
    curl -fsS -o /dev/null "$url" 2>/dev/null && return 0
    sleep 1
  done
  printf 'ERROR: %s did not answer after %s attempts\n' "$url" "$startup_attempts" >&2
  return 1
}

prometheus=$(start prometheus "$(pinned_image prometheus)" 9090)
loki=$(start loki "$(pinned_image loki)" 3100 -config.file=/etc/loki/local-config.yaml)
wait_for "http://$prometheus/api/v1/format_query?query=up" || exit 2
wait_for "http://$loki/loki/api/v1/format_query?query=%7Bjob%3D%22x%22%7D" || exit 2

python3 "$repo_root/scripts/runbook_queries.py" \
  --prometheus "$prometheus" --loki "$loki" "$@"
