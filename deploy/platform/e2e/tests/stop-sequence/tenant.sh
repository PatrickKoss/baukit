#!/usr/bin/env bash
# Usage: tenant.sh NAMESPACE. Turns the namespace into a tenant with components/tenant, and lets Flux
# apply release/old of the snapshot there.
set -euo pipefail

[[ $# -eq 1 ]] || { printf 'usage: %s NAMESPACE\n' "${0##*/}" >&2; exit 2; }
namespace=$1
git_url=${BAUKIT_E2E_GIT_URL:-http://host.k3d.internal:9418/baukit.git}
e2e_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
dir=$(mktemp -d)
clean_up() {
  trap '' HUP INT TERM
  rm -rf "$dir"
}
clean_up_and_exit() {
  clean_up
  trap - EXIT
  exit "$1"
}
trap clean_up EXIT
trap 'clean_up_and_exit 129' HUP
trap 'clean_up_and_exit 130' INT
trap 'clean_up_and_exit 143' TERM

cp -R "$e2e_dir/../components/tenant" "$dir/tenant-component"
cat >"$dir/kustomization.yaml" <<YAML
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
namespace: $namespace
resources:
  - tenant.yaml
components:
  - tenant-component
YAML
cat >"$dir/tenant.yaml" <<YAML
apiVersion: v1
kind: Namespace
metadata:
  name: $namespace
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: baukit-tenant
  annotations:
    config.kubernetes.io/local-config: "true"
data:
  sopsSecretName: sops-age-tenant
  sopsAgeRecipient: age1qyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqs3290gq
---
apiVersion: source.toolkit.fluxcd.io/v1
kind: GitRepository
metadata:
  name: baukit
spec:
  interval: 10m
  timeout: 1m
  url: $git_url
  ref:
    branch: main
YAML
kubectl kustomize "$dir" | kubectl apply -f -
bash "$e2e_dir/product-gateway.sh" "$namespace" stop-sequence.localhost stop-sequence-web.localhost
kubectl -n "$namespace" apply -f - <<YAML
apiVersion: kustomize.toolkit.fluxcd.io/v1
kind: Kustomization
metadata:
  name: release
spec:
  interval: 10m
  retryInterval: 15s
  timeout: 1m
  path: ./deploy/platform/e2e/tests/stop-sequence/release/old
  prune: true
  serviceAccountName: flux-reconciler
  targetNamespace: $namespace
  postBuild:
    substitute:
      NAMESPACE: $namespace
  sourceRef:
    kind: GitRepository
    name: baukit
YAML
