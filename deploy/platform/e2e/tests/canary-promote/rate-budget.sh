#!/usr/bin/env bash
# Checks the websecure entrypoint's default-rate-limit through a port-forward to Traefik.
#
#   rate-budget.sh PORT HOST OTHER OTHER_PATH
#
# One client floods https://HOST for at least flood_seconds from two loops that open a new connection
# per round, while it asks https://OTHER/OTHER_PATH, a route on another Gateway, a few times a second
# on fresh connections. It passes when the rate limit on HOST refused the client, all connections
# together got no more than the token buckets Traefik can have handed that client for the time the
# flood ran, and OTHER answered every request with 200.
#
# Every request through PORT comes from one address, so the counts hold however slow the runner is.
# A single request's answer from HOST does not: the flood reaches Traefik in waves, one per round
# trip through the port-forward, and the bucket refills between them.
set -euo pipefail

[[ $# -eq 4 ]] || { printf 'usage: %s PORT HOST OTHER OTHER_PATH\n' "${0##*/}" >&2; exit 2; }
port=$1 host=$2 other=$3 other_path=$4

average_per_second=100
burst=200
flood_seconds=5
flooders=2
requests_per_round=2000
streams_per_connection=100
sibling_interval_seconds=0.2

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

kubectl -n traefik port-forward deploy/traefik :9100 >"$dir/metrics-pf.log" 2>&1 &
deadline=$(($(date +%s) + 30))
until metrics_port=$(sed -n 's/^Forwarding from 127\.0\.0\.1:\([0-9]*\) .*/\1/p' "$dir/metrics-pf.log" | head -n 1) &&
  [ -n "$metrics_port" ]; do
  [ "$(date +%s)" -lt "$deadline" ] || { echo 'port-forward to the Traefik metrics never started' >&2; exit 1; }
  sleep 1
done
reloads() { curl -sS "http://127.0.0.1:$metrics_port/metrics" | sed -n 's/^traefik_config_reloads_total //p'; }

reloads_before=$(reloads)
started=$(date +%s.%N)
flood_end=$(($(date +%s) + flood_seconds))
flood() {
  local round=0
  while [ "$(date +%s)" -lt "$flood_end" ]; do
    round=$((round + 1))
    curl -ks --parallel --parallel-max "$streams_per_connection" --resolve "$host:$port:127.0.0.1" -o /dev/null \
      -w '%{http_code} %header{x-retry-in}\n' "https://$host:$port/?f=$1&r=$round&n=[1-$requests_per_round]" >>"$dir/flood-$1"
  done
}
floods=()
for flooder in $(seq "$flooders"); do
  flood "$flooder" &
  floods+=($!)
done
flooding() {
  local flood
  for flood in "${floods[@]}"; do kill -0 "$flood" 2>/dev/null && return 0; done
  return 1
}
probes=()
while flooding; do
  curl -ksS -o /dev/null -w '%{http_code}\n' --resolve "$other:$port:127.0.0.1" \
    "https://$other:$port$other_path" >"$dir/sibling-${#probes[@]}" 2>&1 &
  probes+=($!)
  sleep "$sibling_interval_seconds"
done
wait "${floods[@]}" || true
seconds=$(awk -v start="$started" -v end="$(date +%s.%N)" 'BEGIN { printf "%.1f", end - start }')
reloads_after=$(reloads)
wait "${probes[@]}" || true

codes() { sort | uniq -c | tr -s ' \n' ' '; }
accepted=$(cat "$dir"/flood-* | grep -c '^200 ' || true)
refused=$(cat "$dir"/flood-* | grep -c '^429 [0-9]' || true)
reloaded=$((reloads_after - reloads_before))
# Each reload starts a new bucket with a full burst. Traefik also drops a bucket that saw no request
# for more than a second (its expiry is a whole second), and the next request starts a full one. A
# port-forward stall of a second does that, and the dropped bucket would have refilled by `rate`
# tokens over the gap, so each drop adds at most burst - rate, and at most one fits in each second:
# https://github.com/traefik/traefik/blob/v3.8.0/pkg/middlewares/ratelimiter/ttlmap/ttlmap.go
budget=$(awk -v burst="$burst" -v rate="$average_per_second" -v seconds="$seconds" -v reloaded="$reloaded" \
  'BEGIN { printf "%d", burst * (reloaded + 1) + rate * seconds + (burst - rate) * int(seconds) }')
echo "flood on $host from $flooders loops: $accepted accepted, $refused refused by the rate limit," \
  "$(cut -d ' ' -f 1 "$dir"/flood-* | codes)in ${seconds}s with $reloaded reloads, budget $budget;" \
  "$other on fresh connections: $(cat "$dir"/sibling-* | codes)"
[ "$refused" -gt 0 ] || { echo "the rate limit on $host never refused the client over its budget" >&2; exit 1; }
[ "$accepted" -le "$budget" ] ||
  { echo "$host accepted $accepted requests, more than the buckets Traefik can have handed one client, $budget" >&2; exit 1; }
[ "${#probes[@]}" -gt 0 ] || { echo "$other was never asked during the flood" >&2; exit 1; }
if [ -n "$(cat "$dir"/sibling-* | grep -v '^200$' || true)" ]; then
  echo "$other did not answer 200 to every request while $host was over its budget" >&2
  exit 1
fi
