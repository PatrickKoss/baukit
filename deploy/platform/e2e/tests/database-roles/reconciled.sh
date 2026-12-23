#!/usr/bin/env bash
# Waits until CNPG has applied the current spec of the Database.
set -euo pipefail
generation=$(kubectl -n postgres get database e2e-roles -o jsonpath='{.metadata.generation}')
kubectl -n postgres wait database/e2e-roles --for=jsonpath='{.status.observedGeneration}'="$generation" --timeout=2m
kubectl -n postgres wait database/e2e-roles --for=jsonpath='{.status.applied}'=true --timeout=1m
