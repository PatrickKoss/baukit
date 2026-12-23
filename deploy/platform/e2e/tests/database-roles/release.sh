#!/usr/bin/env bash
# Usage: release.sh RELEASE [HELM_ARGUMENT...]. Deploys the chart, whose migrate Job runs migrate.sh.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
release=$1
shift
image=$(kubectl -n postgres get cluster postgres-cluster -o jsonpath='{.status.image}')
helm upgrade --install roles-app ../../../../chart/baukit-app --namespace e2e-roles --values values.yaml "$@" \
  --set-string "migration.image.repository=${image%%[:@]*},migration.image.tag=,migration.image.digest=${image##*@}" \
  --set-string "migration.env[0].name=MIGRATION_RELEASE,migration.env[0].value=$release" \
  --wait --timeout 4m
