#!/usr/bin/env bash
# Applies components/product-gateway for a namespace, on the certificate of Gateway traefik/platform,
# and waits until Traefik programs it. Suites remove it with: kubectl -n traefik delete gateway NAMESPACE
#
#   product-gateway.sh NAMESPACE API_HOST WEB_HOST
set -euo pipefail

[ "$#" -eq 3 ] || { printf 'usage: %s NAMESPACE API_HOST WEB_HOST\n' "${0##*/}" >&2; exit 2; }
namespace=$1 api_host=$2 web_host=$3
component=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../components/product-gateway" && pwd)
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
cp -R "$component" "$dir/product-gateway"
certificate=$(kubectl -n traefik get gateway platform -o jsonpath='{.spec.listeners[0].tls.certificateRefs[0].name}')
cat >"$dir/kustomization.yaml" <<YAML
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - config.yaml
components:
  - product-gateway
YAML
cat >"$dir/config.yaml" <<YAML
apiVersion: v1
kind: ConfigMap
metadata:
  name: baukit-product-gateway
  annotations:
    config.kubernetes.io/local-config: "true"
data:
  namespace: $namespace
  apiHost: $api_host
  webHost: $web_host
  certificateSecret: $certificate
YAML
kubectl kustomize "$dir" | kubectl apply -f -
kubectl -n traefik wait --for=condition=Accepted "gateway/$namespace" --timeout=60s
kubectl -n traefik wait --for=condition=Programmed "gateway/$namespace" --timeout=60s
