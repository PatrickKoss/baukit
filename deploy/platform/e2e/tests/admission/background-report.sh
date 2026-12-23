#!/usr/bin/env bash
# Waits until Kyverno's background scan has reported POLICY on a ClusterRole.
#
#   background-report.sh POLICY [STALL_SECONDS] [POLL_SECONDS]
#
# The scan reports one kind after the other and takes minutes on a small node, with ClusterRoles
# near the end. The wait goes on while new reports appear and fails after STALL_SECONDS without one.
# The timeout of the step limits the whole wait.
set -euo pipefail

policy=${1:?POLICY is not set}
stall_seconds=${2:-120}
poll_seconds=${3:-5}

reported() {
  kubectl get clusterpolicyreports.wgpolicyk8s.io -o json | jq -e --arg policy "$policy" '
    any(.items[]; .scope.kind == "ClusterRole" and any(.results[]?; .policy == $policy))' >/dev/null
}

reports_by_kind() {
  kubectl get policyreports.wgpolicyk8s.io,clusterpolicyreports.wgpolicyk8s.io -A \
    -o jsonpath='{range .items[*]}{.scope.kind}{"\n"}{end}' | sort | uniq -c
}

seen=
changed_at=$SECONDS
until reported; do
  if now=$(reports_by_kind) && [ "$now" != "$seen" ]; then
    seen=$now
    changed_at=$SECONDS
  elif [ $((SECONDS - changed_at)) -ge "$stall_seconds" ]; then
    printf 'no %s report on any ClusterRole, and no new report for %ss. Reports by kind:\n%s\n' \
      "$policy" "$stall_seconds" "$seen" >&2
    kubectl -n kyverno logs -l app.kubernetes.io/component=reports-controller --tail=50 >&2
    exit 1
  fi
  sleep "$poll_seconds"
done
printf 'reports by kind when the first ClusterRole report arrived:\n%s\n' "$(reports_by_kind)"
