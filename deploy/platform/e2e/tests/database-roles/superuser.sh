#!/usr/bin/env bash
# Usage: superuser.sh [PSQL_ARGUMENT...]. Runs psql as a superuser on the database of the suite, from the
# client pod of superuser.yaml.
set -euo pipefail
# shellcheck disable=SC2016 # reason: the shell in the pod expands the credentials
exec kubectl -n e2e-roles exec -i job/roles-superuser -- bash -euc \
  'PGUSER=$(cat /credentials/username) PGPASSWORD=$(cat /credentials/password) exec psql "$@"' psql \
  -XtAq -v ON_ERROR_STOP=1 -v database=e2e_roles "$@"
