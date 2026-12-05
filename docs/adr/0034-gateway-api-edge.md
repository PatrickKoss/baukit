# ADR 0034: Products attach HTTPRoutes to their own platform-owned Gateway, and Traefik serves all of them

## Status

Accepted, 2026-12-04.

## Context

Products reached the edge through `Ingress`, `IngressRoute` and
`TraefikService`. Each of them named its own certificate, retry and headers,
and a canary needed a Traefik object that Flagger took over. The Kyverno rules
that keep one tenant off another tenant's host had to parse Traefik's rule
strings.

Gateway API separates the two roles. The platform owns the listener, and a
product owns only the route from a hostname to its Service.

## Decision

Traefik stays as the proxy and reads Gateway API resources.

- Flux installs the Gateway API CRDs from a pinned upstream commit
  (`deploy/platform/gateway-api`). k3s must not install its own.
- The platform owns every Gateway, all in namespace `traefik` and all on the
  same Traefik entrypoints and wildcard certificate Secret. Each tenant
  namespace gets one product Gateway, named after the namespace and stamped
  with `deploy/platform/components/product-gateway`. Its listeners `api` and
  `web` name the product's two hosts and admit routes only from that
  namespace. Tenants may write `HTTPRoute` and `Middleware`, and no other
  Gateway API kind.
- The Gateway `platform` keeps one listener, `https`, on one named platform
  host, never a wildcard. A wildcard listener next to product listeners
  answers 421 for every `IngressRoute` and `Ingress` under it (see the Traefik
  README). Kyverno keeps tenant routes off `platform`.
- A route names its product Gateway, sets `sectionName` `api` or `web` and its
  hostnames, and sends traffic to Services in its own namespace.
- Traefik applies the entrypoint middlewares once per root router, and the
  Gateway provider builds one root router per listener hostname. A listener
  per product host therefore gives each product its own rate and in-flight
  budget per client IP. On one shared wildcard listener all products shared
  one budget.
- The `websecure` entrypoint sets the security headers, limits and the one
  retry for every route. A product adds a `Middleware` through an
  `ExtensionRef` filter only for what the entrypoint does not do.
- Flagger runs with provider `gatewayapi:v1` and writes the canary's
  `HTTPRoute` itself.
- Traefik runs with `GODEBUG=fips140=on`, because Traefik v3.8.0 applies no
  TLSOption to Gateway listeners
  ([traefik#13818](https://github.com/traefik/traefik/issues/13818)) and would
  accept CBC ciphers there.
- Traefik metrics carry a `backend` label, `<namespace>-<service>`. Traefik's
  own service name contains a hash of the match rule and changes with it, so
  alerts and dashboards group by `backend`.

## Enforced by

- Kyverno `restrict-tenant-http-routes` and `restrict-tenant-canaries`, with
  their suites under `deploy/platform/kyverno-policies/tests/`.
- `deploy/platform/lint/test_gateway_api.py` checks the CRD pin, the listener
  hostname, the retry position and the `backend` label.
- The e2e suites `traefik-edge` (ciphers, internal services), `flux-tenancy`
  (who may attach a route) and `canary`.

## Consequences

A product ships one short `HTTPRoute` per Service and no certificate. A new
product host needs a platform change, because it is a listener on the
product's Gateway. FIPS mode refuses
clients that offer only ChaCha20-Poly1305 or only X25519, and it covers
Traefik's outgoing TLS too. Path prefixes match whole segments, so `/api` does
not match `/apifoo`.

## History

- 2026-12-04: accepted. Replaces `Ingress`, `IngressRoute` and
  `TraefikService` for products.
