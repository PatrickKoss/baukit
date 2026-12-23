#!/usr/bin/env bash
# Usage: canary-trace.sh NAMESPACE. Runs while Flagger analyses the healthy canary: sends one traced
# request to the canary pod and one to the primary pod in parallel, and checks with canary_trace.py
# that Tempo holds each trace with that pod's track as baukit.workload.
set -euo pipefail

namespace=$1
e2e_dir=$(cd "$(dirname "$0")/../.." && pwd)
dir=$(mktemp -d)
clean_up() {
  trap '' HUP INT TERM
  local running
  mapfile -t running < <(jobs -p)
  ((${#running[@]} == 0)) || {
    kill "${running[@]}" 2>/dev/null || true
    wait "${running[@]}" 2>/dev/null || true
  }
  rm -rf "$dir"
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

# Usage: forward NAMESPACE TARGET PORT NAME. Sets $forwarded_port.
forward() {
  local log="$dir/$4.log" deadline
  kubectl -n "$1" port-forward "$2" ":$3" >"$log" 2>&1 &
  deadline=$((SECONDS + 30))
  until forwarded_port=$(sed -n 's/^Forwarding from 127\.0\.0\.1:\([0-9]*\) .*/\1/p' "$log" | head -n 1) && [[ -n $forwarded_port ]]; do
    ((SECONDS < deadline)) || { echo "port-forward to $2 never started" >&2; cat "$log" >&2; return 1; }
    sleep 1
  done
}

ready_pod() {
  local deadline=$((SECONDS + 90)) pod
  until pod=$(kubectl -n "$namespace" get pods -l "baukit.dev/workload=$1" \
    -o jsonpath='{range .items[*]}{.metadata.name} {.status.containerStatuses[0].ready} {.metadata.deletionTimestamp}{"\n"}{end}' |
    awk '$2 == "true" && NF == 2 { print $1; exit }') && [[ -n $pod ]]; do
    ((SECONDS < deadline)) || { echo "no Ready pod for $1" >&2; kubectl -n "$namespace" get pods -o wide >&2; return 1; }
    sleep 1
  done
  printf '%s\n' "$pod"
}

collector_ip=$(kubectl -n observability get service otel-collector -o jsonpath='{.spec.clusterIP}')
forward observability svc/tempo 3200 tempo
tempo_port=$forwarded_port
canary_pod=$(ready_pod echo-api)
primary_pod=$(ready_pod echo-api-primary)
forward "$namespace" "pod/$canary_pod" 8080 canary
canary_port=$forwarded_port
forward "$namespace" "pod/$primary_pod" 8080 primary
primary_port=$forwarded_port
check() {
  python3 "$e2e_dir/canary_trace.py" --echo-url "http://127.0.0.1:$2" \
    --tempo-url "http://127.0.0.1:$tempo_port" --collector-ip "$collector_ip" --workload "$1"
}
check echo-api "$canary_port" &
canary_pid=$!
check echo-api-primary "$primary_port" &
primary_pid=$!
rc=0
wait "$canary_pid" || rc=1
wait "$primary_pid" || rc=1
((rc == 0))
