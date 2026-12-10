# shellcheck shell=bash
# Sourced by deploy validators. Usage: baukit_pull_chart <reference> <version> <destination> <log>
# Pulls a chart with helm, retrying with a growing pause, and prints the last attempt's output to
# stderr when every attempt failed. BAUKIT_CHART_PULL_ATTEMPTS and BAUKIT_CHART_PULL_BACKOFF_SECONDS
# override the defaults.

baukit_pull_chart() {
  local reference=$1 version=$2 destination=$3 log=$4
  local attempts=${BAUKIT_CHART_PULL_ATTEMPTS:-4}
  local backoff=${BAUKIT_CHART_PULL_BACKOFF_SECONDS:-5}
  local attempt
  for ((attempt = 1; attempt <= attempts; attempt++)); do
    if helm pull "$reference" --version "$version" --destination "$destination" >"$log" 2>&1; then
      return 0
    fi
    if ((attempt < attempts)); then
      sleep $((backoff * attempt))
    fi
  done
  sed 's/^/  helm: /' "$log" >&2
  return 1
}
