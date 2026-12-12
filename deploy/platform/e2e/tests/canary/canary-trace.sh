#!/usr/bin/env bash
# Usage: canary-trace.sh NAMESPACE. Runs while Flagger analyses the healthy canary: sends one traced
# request to the canary pod and one to the primary pod, and checks with canary_trace.py that Tempo
# holds each trace with that pod's track as baukit.workload.
set -euo pipefail

namespace=$1
e2e_dir=$(cd "$(dirname "$0")/../.." && pwd)
dir=$(mktemp -d)
cleanup() {
  local pid_file
  for pid_file in "$dir"/*.pid; do
    [[ -e $pid_file ]] && kill "$(cat "$pid_file")" 2>/dev/null || true
  done
  rm -rf "$dir"
}
trap cleanup EXIT

# Usage: forward NAMESPACE TARGET PORT NAME. Starts a port-forward, records its PID in $dir/NAME.pid
# and prints its local port.
forward() {
  local log="$dir/$4.log" port deadline
  kubectl -n "$1" port-forward "$2" ":$3" >"$log" 2>&1 &
  echo $! >"$dir/$4.pid"
  deadline=$((SECONDS + 30))
  until port=$(sed -n 's/^Forwarding from 127\.0\.0\.1:\([0-9]*\) .*/\1/p' "$log" | head -n 1) && [[ -n $port ]]; do
    ((SECONDS < deadline)) || { echo "port-forward to $2 never started" >&2; cat "$log" >&2; return 1; }
    sleep 1
  done
  printf '%s\n' "$port"
}

# Usage: ready_pod WORKLOAD. Prints a Ready pod of that track that is not terminating, waiting while
# Flagger scales it up. The canary pod of the previous promotion stays Ready through its preStop drain.
ready_pod() {
  local deadline=$((SECONDS + 90)) pod
  until pod=$(kubectl -n "$namespace" get pods -l "baukit.dev/workload=$1" \
    -o jsonpath='{range .items[*]}{.metadata.name} {.status.containerStatuses[0].ready} {.metadata.deletionTimestamp}{"\n"}{end}' |
    awk '$2 == "true" && NF == 2 { print $1; exit }') && [[ -n $pod ]]; do
    ((SECONDS < deadline)) || { echo "no Ready pod for $1" >&2; kubectl -n "$namespace" get pods -o wide >&2; return 1; }
    sleep 2
  done
  printf '%s\n' "$pod"
}

collector_ip=$(kubectl -n observability get service otel-collector -o jsonpath='{.spec.clusterIP}')
tempo_port=$(forward observability svc/tempo 3200 tempo)
canary_pod=$(ready_pod echo-api)
primary_pod=$(ready_pod echo-api-primary)
canary_port=$(forward "$namespace" "pod/$canary_pod" 8080 canary)
primary_port=$(forward "$namespace" "pod/$primary_pod" 8080 primary)
check() {
  python3 "$e2e_dir/canary_trace.py" --echo-url "http://127.0.0.1:$2" \
    --tempo-url "http://127.0.0.1:$tempo_port" --collector-ip "$collector_ip" --workload "$1"
}
check echo-api "$canary_port"
check echo-api-primary "$primary_port"
