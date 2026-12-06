# Gateway API

This base installs the Gateway API `v1.7.0` standard CRDs and the upstream
`safe-upgrades` admission policy. Flux reads them from the upstream repository
at the commit that `git-repository.yaml` pins. Renovate updates the tag and the
commit together.

The k3s component `gateway-api-crd` must be off, see `../traefik/README.md`.
`kyverno-policies`, `traefik` and `flagger` depend on this base in every overlay.

Flux never deletes these CRDs. They carry
`kustomize.toolkit.fluxcd.io/prune: disabled` and their Kustomization sets
`deletionPolicy: Orphan`, because deleting a CRD deletes every Gateway and
HTTPRoute in the cluster. A CRD that a new version drops stays until you delete
it by hand.

`validate.sh` fetches the pinned commit once into `.helm-cache` and builds the
kubeconform schemas from it.

## Existing clusters

k3s v1.35 and later install the Gateway API CRDs from their packaged
`gateway-api-crd` chart. Moving such a cluster to this base:

1. Apply the release. Flux server-side applies the `v1.7.0` CRDs over the
   chart's ones with `force`, so they report `v1.7.0` within one reconcile.
2. Add `gateway-api-crd` to `disable` in `/etc/rancher/k3s/config.yaml` on
   every server and restart k3s one server at a time.

On that restart k3s deletes the `gateway-api-crd` HelmChart and helm-controller
runs `helm uninstall` in Job `helm-delete-gateway-api-crd`. The chart marks
every CRD with `helm.sh/resource-policy: keep`, so Helm leaves them, and the
Gateways and HTTPRoutes in them stay. Measured on k3s v1.37.2+k3s1: the HelmChart
was gone 22 s after the restart, the CRDs kept their creation time and
`v1.7.0`, and a Gateway and HTTPRoute created on the chart's `v1.6.3` CRDs
survived. The CRDs keep the chart's `meta.helm.sh/*` annotations and
`app.kubernetes.io/managed-by: Helm` label; nothing reads them once the release
is gone.

Do not leave the component enabled. A restart on the same k3s version did not
reinstall the chart, but a k3s upgrade ships a new chart, and its
`forceConflicts: true` upgrade takes the fields back and downgrades the CRDs to
the bundle that k3s packages.
