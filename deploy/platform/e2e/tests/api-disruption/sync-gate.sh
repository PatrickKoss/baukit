#!/usr/bin/env bash
# Proves that a new Traefik pod waits for the NetworkPolicy sync before it serves.
#
#   sync-gate.sh run       block the sync target, roll Traefik under load, check the gate, unblock
#   sync-gate.sh restore   put the policy and the Flux Kustomization back after a failed run
#
# The policy that admits Traefik at the sync target is set to admit nothing, as if kube-router had
# not yet added the new pod's IP. The new pod must stay unstarted while the old pod serves every
# request, and the rollout must finish once the policy admits Traefik again.
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
policy=allow-sync-target-from-traefik
not_a_probe_pod='!baukit.dev/netpol-probe'
selector="app.kubernetes.io/name=traefik,$not_a_probe_pod"
state=traefik-sync-gate
target=traefik-sync-target
target_port=8090
blocked_seconds=20
enforce_deadline_seconds=60
new_pod_deadline_seconds=60
old_pod_deadline_seconds=90
min_ok=100
rollout_timeout=3m
poll_seconds=1
# Warm-up excluded: the blocked window, then the start, readiness and the old pod's shutdown.
load_seconds=$((blocked_seconds + 90))

# UTC like the loader's failure lines, so each failure falls into a phase.
say() {
  printf '%s %s\n' "$(date -u +%T)" "$*"
}

traefik_pods() {
  kubectl -n traefik get pods -l "$selector" -o jsonpath='{.items[*].metadata.name}'
}

container_field() {
  kubectl -n traefik get pod "$1" -o jsonpath="{.status.containerStatuses[0].$2}" 2>/dev/null || true
}

flux_label() {
  kubectl -n traefik get networkpolicy "$policy" -o jsonpath="{.metadata.labels.kustomize\.toolkit\.fluxcd\.io/$1}"
}

set_suspend() {
  kubectl -n "$2" patch kustomizations.kustomize.toolkit.fluxcd.io "$1" --type=merge \
    -p "{\"spec\":{\"suspend\":$3}}" >/dev/null
}

set_ingress() {
  kubectl -n traefik patch networkpolicy "$policy" --type=json \
    -p "[{\"op\":\"replace\",\"path\":\"/spec/ingress\",\"value\":$1}]" >/dev/null
}

old_pod_reaches_target() {
  kubectl -n traefik exec "$1" -- nc -z -w 2 "$target" "$target_port" >/dev/null 2>&1
}

wait_until_blocked() {
  local deadline=$(($(date +%s) + enforce_deadline_seconds))
  while old_pod_reaches_target "$1"; do
    [ "$(date +%s)" -lt "$deadline" ] || { echo "the emptied policy still admits $1" >&2; exit 1; }
    sleep "$poll_seconds"
  done
  say "the sync target refuses $1"
}

new_pod_of() {
  local old=$1 deadline=$(($(date +%s) + new_pod_deadline_seconds)) pod
  while [ "$(date +%s)" -lt "$deadline" ]; do
    for pod in $(traefik_pods); do
      case " $old " in *" $pod "*) ;; *) echo "$pod" && return 0 ;; esac
    done
    sleep "$poll_seconds"
  done
  echo "no new Traefik pod appeared" >&2
  exit 1
}

hold_while_blocked() {
  local new=$1 old=$2 end=$(($(date +%s) + blocked_seconds)) pod
  while [ "$(date +%s)" -lt "$end" ]; do
    if [ "$(container_field "$new" started)" = true ]; then
      echo "new Traefik pod $new passed its startup probe while the sync target refused it" >&2
      exit 1
    fi
    for pod in $old; do
      [ "$(container_field "$pod" ready)" = true ] || { echo "old Traefik pod $pod left service" >&2; exit 1; }
    done
    sleep "$poll_seconds"
  done
  say "new Traefik pod $new stayed unstarted for ${blocked_seconds}s, $old kept serving"
}

wait_old_gone() {
  local deadline=$(($(date +%s) + old_pod_deadline_seconds)) pod
  for pod in $1; do
    until ! kubectl -n traefik get pod "$pod" >/dev/null 2>&1; do
      [ "$(date +%s)" -lt "$deadline" ] || { echo "old Traefik pod $pod is still present" >&2; exit 1; }
      sleep "$poll_seconds"
    done
  done
}

run() {
  local ks ks_ns ingress annotation original old new
  ks=$(flux_label name)
  ks_ns=$(flux_label namespace)
  [ -n "$ks" ] && [ -n "$ks_ns" ] || { echo "$policy carries no Flux Kustomization labels" >&2; exit 1; }
  ingress=$(kubectl -n traefik get networkpolicy "$policy" -o jsonpath='{.spec.ingress}')
  annotation='kubectl\.kubernetes\.io/restartedAt'
  original=$(kubectl -n traefik get deployment traefik \
    -o jsonpath="{.spec.template.metadata.annotations.$annotation}")
  kubectl -n traefik rollout status deployment/traefik --timeout="$rollout_timeout"
  old=$(traefik_pods)
  [ -n "$old" ] || { echo "no Traefik pod before the rollout" >&2; exit 1; }
  kubectl -n "$NAMESPACE" create configmap "$state" --from-literal=kustomization="$ks" \
    --from-literal=kustomizationNamespace="$ks_ns" --from-literal=ingress="$ingress" \
    --from-literal=restartedAt="$original"
  set_suspend "$ks" "$ks_ns" true
  set_ingress '[]'
  wait_until_blocked "${old%% *}"
  bash "$script_dir/edge-load.sh" start sync-gate echo-disruption.localhost "$load_seconds"
  kubectl -n traefik rollout restart deployment/traefik
  new=$(new_pod_of "$old")
  say "new Traefik pod $new created"
  hold_while_blocked "$new" "$old"
  set_ingress "$ingress"
  set_suspend "$ks" "$ks_ns" false
  say "the sync target admits Traefik again, Flux resumed"
  kubectl -n traefik rollout status deployment/traefik --timeout="$rollout_timeout"
  say "rollout complete, waiting for $old to exit"
  wait_old_gone "$old"
  say "old Traefik pod $old is gone, the rollout finished once the sync target admitted Traefik"
  bash "$script_dir/edge-load.sh" finish sync-gate 0 "$min_ok"
}

restore() {
  local data original
  data=$(kubectl -n "$NAMESPACE" get configmap "$state" -o json 2>/dev/null) || exit 0
  set_ingress "$(jq -r '.data.ingress' <<<"$data")"
  set_suspend "$(jq -r '.data.kustomization' <<<"$data")" "$(jq -r '.data.kustomizationNamespace' <<<"$data")" false
  if ! kubectl -n "$NAMESPACE" get configmap traefik-original >/dev/null 2>&1; then
    original=$(jq -r '.data.restartedAt' <<<"$data")
    if [ -z "$original" ]; then
      kubectl -n traefik patch deployment traefik --type=json \
        -p '[{"op":"remove","path":"/spec/template/metadata/annotations/kubectl.kubernetes.io~1restartedAt"}]' || true
    else
      kubectl -n traefik patch deployment traefik --type=merge \
        -p "{\"spec\":{\"template\":{\"metadata\":{\"annotations\":{\"kubectl.kubernetes.io/restartedAt\":\"$original\"}}}}}"
    fi
    kubectl -n traefik rollout status deployment/traefik --timeout="$rollout_timeout"
  fi
  kubectl -n "$NAMESPACE" delete configmap "$state"
}

: "${NAMESPACE:?NAMESPACE is not set}"
case ${1:-} in
  run) run ;;
  restore) restore ;;
  *) echo "usage: ${0##*/} run|restore" >&2 && exit 2 ;;
esac
