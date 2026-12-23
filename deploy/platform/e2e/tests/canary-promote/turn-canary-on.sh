#!/usr/bin/env bash
# Turns the canary on for the running release echo the way "Turn the canary on for a running
# release" in the chart README says, while a probe asks https://HOST/ through Traefik five times a
# second.
#
#   turn-canary-on.sh NAMESPACE HOST
#
# It copies the chart's route echo to echo-api, upgrades the release with values.yaml, waits for the
# Canary to exist and to be Initialized, and probes ten more seconds across Flagger's route switch.
# It fails when the probe got any answer other than 200.
set -euo pipefail

[[ $# -eq 2 ]] || { printf 'usage: %s NAMESPACE HOST\n' "${0##*/}" >&2; exit 2; }
namespace=$1 host=$2

readonly probe_interval_seconds=0.2
readonly probe_timeout_seconds=5
readonly after_initialized_seconds=5
readonly ready_seconds=60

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

kubectl -n traefik port-forward svc/traefik :443 >"$dir/pf.log" 2>&1 &
deadline=$(($(date +%s) + ready_seconds))
until port=$(sed -n 's/^Forwarding from 127\.0\.0\.1:\([0-9]*\) .*/\1/p' "$dir/pf.log" | head -n 1) && [[ -n "$port" ]]; do
  (($(date +%s) < deadline)) || { echo 'port-forward to traefik never started' >&2; cat "$dir/pf.log" >&2; exit 1; }
  sleep 1
done

answer() {
  curl -ksS -o /dev/null -w '%{http_code}' --max-time "$probe_timeout_seconds" \
    --resolve "$host:$port:127.0.0.1" "https://$host:$port/" 2>/dev/null || true
}

deadline=$(($(date +%s) + ready_seconds))
until [[ "$(answer)" == 200 ]]; do
  (($(date +%s) < deadline)) || { echo "Traefik never served $host before the upgrade" >&2; exit 1; }
  sleep 1
done

while :; do
  code=$(answer)
  echo "$(date +%T) ${code:-000}" >>"$dir/codes"
  sleep "$probe_interval_seconds"
done &
probe=$!

kubectl -n "$namespace" get httproute echo -o json |
  jq '{apiVersion, kind, metadata: {name: "echo-api", namespace: .metadata.namespace}, spec}' |
  kubectl create -f -
helm upgrade echo ../../../../chart/baukit-app --namespace "$namespace" --values values.yaml --wait --timeout 4m
kubectl -n "$namespace" wait canary/echo-api --for=create --timeout=5m
kubectl -n "$namespace" wait canary/echo-api --for=jsonpath='{.status.phase}'=Initialized --timeout=5m
sleep "$after_initialized_seconds"
kill "$probe"
wait "$probe" 2>/dev/null || true

total=$(wc -l <"$dir/codes")
failed=$(grep -cv ' 200$' "$dir/codes" || true)
echo "probe of $host: $total requests, $failed not answered 200"
if ((total == 0 || failed > 0)); then
  grep -v ' 200$' "$dir/codes" >&2 || true
  exit 1
fi
