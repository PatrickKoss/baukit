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

A metric check without data fails, so a canary needs requests during its analysis. This base installs
no loadtester: the loadtester runs the commands it receives over HTTP, so each app runs its own in its
own namespace.

### Synthetic traffic from the app chart

Set `canary.traffic.enabled=true` on `baukit-app`. The chart renders the loadtester, its
NetworkPolicy and the Canary's `pre-rollout` and `rollout` webhooks. Use this unless the app needs its
own rollout gate.

### How Flagger reaches a loadtester

`network-policy.yaml` lets Flagger open connections to pods that match all of these:

- the namespace carries `baukit.dev/tenant: "true"`;
- the pod carries `app.kubernetes.io/name: loadtester`;
- the pod port is 8080.

The app chart and the upstream `loadtester` chart both set that label and that port. `fullnameOverride`
keeps the upstream label and `nameOverride` changes it, so leave `nameOverride` unset. The pod's own
NetworkPolicy must admit pods with `app.kubernetes.io/name: flagger` from namespace `flagger-system` on
8080, and nothing else. Outside a tenant namespace, add your own egress policy for Flagger.

Flagger can reach the loadtester of every tenant, so `restrict-tenant-canaries` denies a tenant Canary
whose webhook URL is not `http://<service>.<own namespace>`, with or without `.svc.cluster.local`. Flagger also puts the Canary's namespace into each webhook call, and the loadtester answers 403 when it does
not match `-namespace-regexp`. The app chart sets that argument to its own namespace. With the upstream
chart set `cmd.namespaceRegexp` too, which is empty by default and then admits every namespace.

### A rollout gate of your own

An app that must pass a smoke test before it takes traffic installs the upstream Flagger loadtester
chart `0.39.0` in its own environment namespace. Name the HelmRelease `flagger-loadtester` and give it
a namespaced `HelmRepository` for `https://flagger.app`. This base installs Flagger from the signed OCI
chart, but upstream publishes the loadtester chart only in that HTTPS index (no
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
    namespaceRegexp: ^<namespace>$
```

Build the custom image FROM a small runtime, copy in the upstream
`loadtester` binary from
`ghcr.io/fluxcd/flagger-loadtester:0.39.0@sha256:6a8546993cb574cdd9d42a84430eca2b74c30bf91349e36aa60969b46655f059`,
and add the pinned product smoke executable. The Canary `pre-rollout` webhook uses `type: bash` and
invokes that executable against `<product>-canary` directly: the loadtester answers when the command
has ended, with 500 when it failed. `type: cmd` answers 202 at once and runs the command in the
background, so its result gates nothing. Set the webhook's `timeout` above the run time of the command;
the default is 10 seconds. Credentials remain in an existing SOPS-managed Secret, never in this base or
image. Each app grants its gate only DNS, identity provider, Prometheus, and canary-Service egress.
