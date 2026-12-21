#!/usr/bin/env bash
# Prints the master that the Sentinel of POD knows.
#
#   sentinel-master.sh NAMESPACE POD [WAIT_SECONDS]
#
# Sentinel restarts to read a renewed server certificate, so for a moment its socket refuses, resets
# or knows no master. The question is asked again for WAIT_SECONDS.
set -euo pipefail

namespace=${1:?NAMESPACE is not set}
pod=${2:?POD is not set}
wait_seconds=${3:-30}

deadline=$((SECONDS + wait_seconds))
while :; do
  answer=$(kubectl -n "$namespace" exec "$pod" -c sentinel -- \
    redis-cli -s /tmp/sentinel.sock --raw SENTINEL get-master-addr-by-name mymaster 2>&1) || true
  if [ "$(sed -n 2p <<<"$answer")" = 6379 ]; then
    sed -n 1p <<<"$answer"
    exit 0
  fi
  if [ "$SECONDS" -ge "$deadline" ]; then
    printf 'the Sentinel of %s named no master for %ss: %s\n' "$pod" "$wait_seconds" "$answer" >&2
    exit 1
  fi
  sleep 1
done
