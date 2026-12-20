#!/usr/bin/env bash
# Ships the echo-faulty image, which is ready and answers only 500, and fails if Flagger gives the
# canary any share of the route before the rollback. Usage: no-user-traffic.sh NAMESPACE
set -euo pipefail

readonly ANALYSIS_TIMEOUT_SECONDS=300

namespace=$1

canary_weight() {
  kubectl -n "$namespace" get httproute echo-api \
    -o jsonpath='{.spec.rules[0].backendRefs[?(@.name=="echo-api-canary")].weight}'
}

flagger_log() {
  kubectl -n flagger-system logs deployment/flagger --since=10m | grep "echo-api.$namespace"
}

helm upgrade echo ../../../../chart/baukit-app --namespace "$namespace" \
  --values values.yaml --set podAnnotations.revision=faulty \
  --set api.image.repository=localhost/baukit-e2e/echo-faulty --wait --timeout 4m

progressing=false
deadline=$((SECONDS + ANALYSIS_TIMEOUT_SECONDS))
while ((SECONDS < deadline)); do
  weight=$(canary_weight)
  if [[ ${weight:-0} != 0 ]]; then
    printf 'a canary that answers only 500 got %s percent of the route\n' "$weight" >&2
    exit 1
  fi
  phase=$(kubectl -n "$namespace" get canary echo-api -o jsonpath='{.status.phase}')
  if [[ $phase == Progressing ]]; then
    progressing=true
  elif [[ $progressing == true && $phase == Failed ]]; then
    log=$(flagger_log)
    grep -E 'advancement pre-rollout check .* failed' <<<"$log" && exit 0
    printf 'the canary failed, but not on its pre-rollout check:\n%s\n' "$log" >&2
    exit 1
  fi
  sleep 1
done
printf 'the canary did not fail within %s s, its phase is %s\n' "$ANALYSIS_TIMEOUT_SECONDS" "$phase" >&2
exit 1
