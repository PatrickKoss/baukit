#!/usr/bin/env bash
# Usage: probe-job.sh RELEASE. Runs probe.sh in a pod that mounts the copy of the app login.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
image=$(kubectl -n postgres get cluster postgres-cluster -o jsonpath='{.status.image}')
sed "s#PROBE_IMAGE#$image#; s#RELEASE#$1#" probe.yaml | kubectl -n e2e-roles apply -f -
deadline=$(($(date +%s) + 130))
until finished=$(kubectl -n e2e-roles get job "roles-probe-$1" -o jsonpath='{.status.succeeded}{.status.failed}') && [ -n "$finished" ]; do
  [ "$(date +%s)" -lt "$deadline" ] || break
  sleep 1
done
kubectl -n e2e-roles logs "job/roles-probe-$1"
[ "$(kubectl -n e2e-roles get job "roles-probe-$1" -o jsonpath='{.status.succeeded}')" = 1 ]
