# Flagger progressive-delivery base

This base installs Flagger 1.45.0 in `flagger-system` with the
`gatewayapi:v1` provider, the shared kube-prometheus-stack server, and
`baukit.dev/workload` as the only rollout selector. The Flagger chart installs
its CRDs through Helm. Reusable Baukit MetricTemplates live beside the
controller; products supply only `product`, `environment`, intervals, and
threshold ranges on their Canary resources. `baukit-http-error-budget-burn` also
takes `objective`, the availability objective such as `0.999`, and returns how many
times faster than that objective allows the canary spends its error budget.

## Overlay contract

Compose this base only after Traefik and kube-prometheus-stack are available.
The target cluster must provide:

- the Gateway API CRDs and, per tenant namespace, the product Gateway in `traefik` (`../components/product-gateway`);
- Prometheus at
  `kube-prometheus-stack-prometheus.observability.svc.cluster.local:9090`,
  selecting ServiceMonitors from the app and `flagger-system` namespaces;
- API Deployments whose immutable selector and pod template both carry a
  unique `baukit.dev/workload=<product>-api` label;
- no HTTPRoute of its own for the API: Flagger writes one named after the API
  Service from the Canary's `gatewayRefs`, `hosts` and `match`. The app brings
  clone-safe Services, ServiceMonitors, and NetworkPolicies;
- one product-owned Canary in each environment. Outside tenant namespaces,
  reference the shared MetricTemplates in `flagger-system`; API error
  budget burn, error percentage and HTTP p95 are the normal blocking metrics. A tenant Canary
  may not (`restrict-tenant-canaries`): those templates query Prometheus
  unscoped with tenant-supplied variables. Copy the query into a MetricTemplate
  in the tenant namespace whose address is that namespace's
  `tenant-metrics-proxy` (see `../components/tenant`). Worker templates are dashboard/diagnostic
  building blocks unless the product explicitly makes workers promotable.

Overlay the HelmRelease only when the Prometheus address or resource sizing
differs. A tenant Canary may use only `gatewayapi:v1` and its product Gateway, the one
named after its namespace (`restrict-tenant-canaries`), as
[ADR 0034](../../../docs/adr/0034-gateway-api-edge.md) describes.

## Per-app loadtester pattern

The loadtester intentionally is not installed by this cluster-scoped base.
The blocking command is product code and its NetworkPolicy trust boundary is
the app namespace, so each app installs the pinned Flagger loadtester chart
`0.38.0` in its own environment namespace. Name the HelmRelease
`flagger-loadtester` and give it a namespaced `HelmRepository` for
`https://flagger.app`. This base installs Flagger from the signed OCI chart,
but upstream publishes the loadtester chart only in that HTTPS index (no
`ghcr.io/fluxcd/charts/loadtester`). Then set:

```yaml
values:
  fullnameOverride: flagger-loadtester
  image:
    repository: <product-rollout-gate-image>
    tag: <same-immutable-release-pin>
    pullPolicy: Never # local k3d flow; use the platform registry policy elsewhere
  podLabels:
    baukit.dev/product: <product>
    baukit.dev/role: rollout-gate
  cmd:
    timeout: 2m
```

Build the custom image FROM a small runtime, copy in the upstream
`loadtester` binary from
`ghcr.io/fluxcd/flagger-loadtester:0.38.0`, and add the pinned product smoke
executable. The Canary `pre-rollout` webhook uses `type: cmd` and invokes that
executable against `<product>-canary` directly. Credentials remain in an
existing SOPS-managed Secret, never in this base or image. This shape keeps
the zero-customer-traffic gate headless and lets each app grant only DNS,
identity provider, Prometheus, and canary-Service egress.

