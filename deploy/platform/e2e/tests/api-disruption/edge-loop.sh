#!/bin/sh
# Runs inside the loader pod. Requests EDGE_HOST through Traefik at EDGE_IP once per interval for
# LOAD_SECONDS, after the first success, and prints one line per failed request and a final summary line.
# Times are UTC. A failure line names when the request started and how long it took, and the summary
# carries the pod's CPU throttling, so a stalled loader shows apart from a stalled edge.
# It uses curl because busybox wget hands TLS to Alpine's ssl_client, which can block on a TLS 1.3
# session ticket before it forwards the request, and then holds the output pipe past wget's timeout:
# https://gitlab.alpinelinux.org/alpine/aports/-/blob/3.24-stable/main/busybox/ssl_client.c
# It names the address with --resolve because curl sends every *.localhost host to loopback without
# reading /etc/hosts: https://datatracker.ietf.org/doc/html/rfc6761#section-6.3
set -u

url=https://$EDGE_HOST/
expected_body='baukit e2e echo'
request_timeout_seconds=2
interval_seconds=0.1

request() {
  curl -ksSf --max-time "$request_timeout_seconds" --resolve "$EDGE_HOST:443:$EDGE_IP" "$url" 2>&1
}

warm_deadline=$(($(date +%s) + WARM_SECONDS))
until body=$(request) && [ "$body" = "$expected_body" ]; do
  if [ "$(date +%s)" -ge "$warm_deadline" ]; then
    echo "never reached $url: $body"
    exit 1
  fi
  sleep 1
done
echo warm

ok=0
failed=0
end=$(($(date +%s) + LOAD_SECONDS))
while [ "$(date +%s)" -lt "$end" ]; do
  started=$(date -u +%T)
  started_s=$(date +%s)
  if body=$(request) && [ "$body" = "$expected_body" ]; then
    ok=$((ok + 1))
  else
    failed=$((failed + 1))
    echo "$started failed after $(($(date +%s) - started_s))s: $body"
  fi
  if [ -f /tmp/stop ]; then
    stop_min_ok=$(cat /tmp/stop 2>/dev/null || echo 0)
    if [ "$ok" -ge "${stop_min_ok:-0}" ]; then
      break
    fi
  fi
  sleep "$interval_seconds"
done
echo "cpu $(tr '\n' ' ' </sys/fs/cgroup/cpu.stat 2>/dev/null)"
echo "summary ok=$ok failed=$failed"
