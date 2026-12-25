#!/usr/bin/env bash
# Usage: only-new-pods.sh NAMESPACE. Runs step 3 to 5 of "Stop the old release before the new one starts"
# in docs/migrations/release-order.md. The first release never gets ready, the second one works. A watch
# records every pod meanwhile. It fails when one of them has the old image, or when the worker started
# before the migrate Job ended.
set -euo pipefail

[[ $# -eq 1 ]] || { printf 'usage: %s NAMESPACE\n' "${0##*/}" >&2; exit 2; }
namespace=$1
readonly new_image=localhost/baukit-e2e/echo:next
readonly primary_replicas=2
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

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

k() { kubectl -n "$namespace" "$@"; }
image_of() { k get deployment "$1" -o jsonpath='{.spec.template.spec.containers[0].image}'; }
replicas_of() { k get deployment "$1" -o jsonpath='{.spec.replicas}'; }

kubectl -n "$namespace" get pods --selector app.kubernetes.io/instance=echo --watch --output-watch-events -o json >"$dir/events" &
watch=$!

k patch canary echo-api --type merge -p '{"spec":{"skipAnalysis":true}}'
flux -n "$namespace" resume helmrelease echo --timeout=2m || true
k wait helmrelease/echo --for=condition=Stalled --timeout=2m
[[ $(image_of echo-worker) == "$new_image" ]] || { echo 'the failed upgrade brought the old worker back' >&2; exit 1; }
[[ $(replicas_of echo-api-primary) == 0 ]] || { echo 'the primary runs after a failed upgrade' >&2; exit 1; }
echo 'the failed upgrade started no old pod'

"$here/push.sh" "$namespace" new
k wait helmrelease/echo --for=condition=Ready --timeout=2m
k wait deployment/echo-api-primary --timeout=2m \
  --for=jsonpath='{.spec.template.spec.containers[0].image}'="$new_image"
[[ $(replicas_of echo-api-primary) == 0 ]] || { echo 'the primary started before it was scaled' >&2; exit 1; }
[[ $(replicas_of echo-worker) == 1 ]] || { echo 'Helm left the worker at 0' >&2; exit 1; }
k scale deployment/echo-api-primary --replicas="$primary_replicas"
k rollout status deployment/echo-api-primary --timeout=2m
k rollout status deployment/echo-worker --timeout=1m
k patch canary echo-api --type merge -p '{"spec":{"skipAnalysis":false}}'
k wait canary/echo-api --for=jsonpath='{.status.phase}'=Succeeded --timeout=1m

kill -0 "$watch" || { echo 'the watch ended early' >&2; exit 1; }
kill "$watch"
wait "$watch" 2>/dev/null || true
jq --slurp --raw-output --arg new "$new_image" '
  map(.object) | group_by(.metadata.uid) | map(last) |
  map({
    pod: .metadata.name,
    process: .metadata.labels["baukit.dev/process"],
    workload: .metadata.labels["baukit.dev/workload"],
    image: .spec.containers[0].image,
    created: .metadata.creationTimestamp,
    ended: .status.containerStatuses[0]?.state.terminated.finishedAt
  }) as $pods |
  ($pods | map(select(.process == "migrate"))) as $migrate |
  ($pods | map(select(.workload == "echo-worker"))) as $worker |
  {
    old_image: ($pods | map(select(.image != $new) | .pod)),
    workloads: ($pods | map(.workload // .process) | unique),
    migrated_first: (($migrate | length) == 2 and ($worker | length) >= 2
      and ($migrate | map(.ended) | min) <= ($worker | map(.created) | min))
  }' "$dir/events" >"$dir/seen"
cat "$dir/seen"
jq --exit-status '.old_image == [] and .migrated_first
  and .workloads == ["echo-api", "echo-api-primary", "echo-worker", "migrate"]' "$dir/seen" >/dev/null
echo 'PASS: no pod had the old image after the stop'
