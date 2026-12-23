#!/usr/bin/env bash
# Usage: render.sh cnpg|access|placeholder. Prints a part of the component as a JSON List: the CNPG
# objects, everything else, or the empty Secret of the app logins. CNPG drops the database and its roles when
# their objects go. It retries until PgBouncer has closed its idle connections, after 10 minutes, so
# the suite's first step waits for that on a kept cluster.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
case "$1" in
  cnpg) part='.apiVersion | startswith("postgresql.cnpg.io/")' ;;
  access) part='.apiVersion | startswith("postgresql.cnpg.io/") | not' ;;
  placeholder) part='.kind == "Secret" and (.metadata.name | endswith("-app"))' ;;
  *) echo "unknown part: $1" >&2; exit 2 ;;
esac
kubectl kustomize database |
  sed 's/ReclaimPolicy: retain/ReclaimPolicy: delete/' |
  kubectl create --dry-run=client --validate=false -o json -f - |
  jq --slurp "{apiVersion: \"v1\", kind: \"List\", items: map(select($part))}"
