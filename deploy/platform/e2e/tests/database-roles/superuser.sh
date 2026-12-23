#!/usr/bin/env bash
# Usage: superuser.sh [PSQL_ARGUMENT...]. Runs psql as postgres on the database of the suite.
set -euo pipefail
primary=$(kubectl -n postgres get cluster postgres-cluster -o jsonpath='{.status.currentPrimary}')
exec kubectl -n postgres exec -i "$primary" -c postgres -- \
  psql -XtAq -v ON_ERROR_STOP=1 -v database=e2e_roles -d e2e_roles "$@"
