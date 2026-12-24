#!/usr/bin/env bash
# Usage: push.sh NAMESPACE RELEASE. Lets Flux apply release/RELEASE, as after a push, and waits for it.
set -euo pipefail
namespace=$1 release=$2
kubectl -n "$namespace" patch kustomization.kustomize.toolkit.fluxcd.io release --type merge \
  -p "{\"spec\":{\"path\":\"./deploy/platform/e2e/tests/stop-sequence/release/$release\"}}"
generation=$(kubectl -n "$namespace" get kustomization.kustomize.toolkit.fluxcd.io release -o jsonpath='{.metadata.generation}')
kubectl -n "$namespace" wait kustomization.kustomize.toolkit.fluxcd.io/release --timeout=1m \
  --for=jsonpath='{.status.observedGeneration}'="$generation"
kubectl -n "$namespace" wait kustomization.kustomize.toolkit.fluxcd.io/release --timeout=1m --for=condition=Ready
