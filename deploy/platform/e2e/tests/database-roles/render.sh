#!/usr/bin/env bash
# Usage: render.sh cnpg|access. Prints a part of the components as a stream of JSON objects: the CNPG
# objects or everything else. CNPG drops the database and its roles when their objects go.
# For a v1 List kubectl downloads the whole OpenAPI v2 document.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
case "$1" in
  cnpg) part='.apiVersion | startswith("postgresql.cnpg.io/")' ;;
  access) part='.apiVersion | startswith("postgresql.cnpg.io/") | not' ;;
  *) echo "unknown part: $1" >&2; exit 2 ;;
esac
kubectl kustomize database |
  sed 's/ReclaimPolicy: retain/ReclaimPolicy: delete/' |
  kubectl create --dry-run=client --validate=false -o json -f - |
  jq "select($part)"
