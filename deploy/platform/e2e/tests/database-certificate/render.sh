#!/usr/bin/env bash
# Usage: render.sh a|b cnpg|access|certificate-placeholder. Prints a part of the two components of a
# tenant as a JSON List: the CNPG objects, everything else, or the empty Secret for the certificate.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
case "$2" in
  cnpg) part='.apiVersion | startswith("postgresql.cnpg.io/")' ;;
  access) part='.apiVersion | startswith("postgresql.cnpg.io/") | not' ;;
  certificate-placeholder) part='.kind == "Secret" and (.metadata.name | test("-cert-[ab]-direct$"))' ;;
  *) echo "unknown part: $2" >&2; exit 2 ;;
esac
kubectl kustomize "databases/$1" |
  sed 's/ReclaimPolicy: retain/ReclaimPolicy: delete/' |
  kubectl create --dry-run=client --validate=false -o json -f - |
  jq --slurp "{apiVersion: \"v1\", kind: \"List\", items: map(select($part))}"
