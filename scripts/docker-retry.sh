#!/usr/bin/env bash
# Usage: docker-retry.sh COMMAND [ARGUMENT ...]
# Runs a Docker command that may pull images and reruns it, at most three times in all, only when
# a registry answered 429 or 5xx or the network failed. Docker Hub's token server sometimes answers
# 502, and one such answer fails the whole command. A missing image, a refused login and every other
# error end it at once. The exception is an image named by digest. When its connection is reset,
# BuildKit asks for the digest as a blob, and the registry reports it missing although it exists. So
# the script asks once more, without a delay, and stops when the same digest is missing again.
# Docker reports a failed pull before it creates a container, so a rerun of `docker run` or
# `docker compose up` starts from the same state. Stdout stays the command's own.
set -uo pipefail

readonly ATTEMPTS=3
readonly REGISTRY_FAILED='toomanyrequests|too many requests|(unexpected|received).* status.*[: ](429|5[0-9][0-9])( |$)'
readonly NETWORK_FAILED='TLS handshake timeout|Client\.Timeout|i/o timeout|no such host|connection (refused|reset by peer|timed out)|network is unreachable|failure in name resolution|unexpected EOF'
readonly DIGEST_MISSING='@sha256:[0-9a-f]{64}: not found|/blobs/sha256:[0-9a-f]{64}: 40[134]( |$)'
readonly DAEMON_SOCKET='dial unix'
delay=${DOCKER_RETRY_DELAY_SECONDS:-15}
missing_before=

if (($# < 1)); then
  echo "usage: docker-retry.sh COMMAND [ARGUMENT ...]" >&2
  exit 64
fi

print_and_keep() {
  local line
  while IFS= read -r line || [[ -n "$line" ]]; do
    printf '%s\n' "$line" >&4
    printf '%s\n' "$line"
  done
}

trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
exec 3>&1 4>&2

for ((attempt = 1; attempt <= ATTEMPTS; attempt++)); do
  errors=$("$@" 2>&1 >&3 3>&- 4>&- | print_and_keep; exit "${PIPESTATUS[0]}")
  status=$?
  ((status == 0)) && exit 0
  if ! reasons=$(grep -Ei "$REGISTRY_FAILED|$NETWORK_FAILED" <<<"$errors" | grep -v "$DAEMON_SOCKET"); then
    missing=$(grep -Eo "$DIGEST_MISSING" <<<"$errors" | grep -Eo 'sha256:[0-9a-f]+' | sort -u)
    [[ -n "$missing" && "$missing" != "$missing_before" ]] || exit "$status"
    missing_before=$missing
    echo "docker-retry: attempt $attempt of $ATTEMPTS found no ${missing%%$'\n'*}, which a reset connection can cause" >&2
    continue
  fi
  echo "docker-retry: attempt $attempt of $ATTEMPTS failed at the registry or the network: ${reasons%%$'\n'*}" >&2
  ((attempt < ATTEMPTS)) || break
  sleep "$delay"
done
exit "$status"
