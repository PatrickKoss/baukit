#!/usr/bin/env bash
# Usage: gradle-retry.sh LOG COMMAND [ARGUMENT ...]
# Runs a Gradle command, writes its output to LOG and to stdout, and reruns it, at most
# three times in all, only when Gradle could not download a plugin or a repository refused a
# download. The Gradle Plugin Portal sometimes answers a plugin jar with a 303 that Gradle cannot
# follow, and Maven Central answers hosted runners with 429 Too Many Requests.
set -uo pipefail

readonly ATTEMPTS=3
readonly DOWNLOAD_FAILED='could not resolve plugin artifact|Received status code (429|5[0-9][0-9]) from server'
delay=${GRADLE_RETRY_DELAY_SECONDS:-30}

if (($# < 2)); then
  echo "usage: gradle-retry.sh LOG COMMAND [ARGUMENT ...]" >&2
  exit 64
fi
log=$1
shift

for ((attempt = 1; attempt <= ATTEMPTS; attempt++)); do
  "$@" 2>&1 | tee "$log"
  status=${PIPESTATUS[0]}
  ((status == 0)) && exit 0
  grep -Eq "$DOWNLOAD_FAILED" "$log" || exit "$status"
  ((attempt < ATTEMPTS)) || break
  echo "gradle-retry: Gradle could not download a dependency, attempt $attempt of $ATTEMPTS" >&2
  sleep "$delay"
done
exit "$status"
