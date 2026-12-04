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
