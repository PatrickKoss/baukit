# Product Gateway component

Stamps one Gateway API `Gateway` for a tenant namespace. It lives in namespace `traefik`, carries the
namespace's name and has two HTTPS listeners on Traefik's `websecure` port: `api` and `web`, each for
one host. Both listeners accept routes only from that namespace
(`kubernetes.io/metadata.name`), and both use the platform's wildcard certificate Secret.

Traefik 3.8 runs the `websecure` entrypoint middlewares (rate limit, in-flight limit, headers, retry)
once per root router, and the Gateway provider builds one root router per listener hostname. A
product on its own Gateway therefore has its own budget per client address. On one shared listener,
one product's burst spent every product's budget for that client.

Tenants never own a Gateway: a tenant listener could claim another tenant's host. The platform
repository creates this one, and `restrict-tenant-http-routes` and `restrict-tenant-canaries` let a
tenant attach only to the Gateway named after its own namespace, with a `sectionName`.

## Use

`components/tenant` puts everything into the tenant namespace, so the Gateway goes into its own
kustomization without `namespace:`, next to the tenant's:

```yaml
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - gateway.yaml          # ConfigMap baukit-product-gateway, see below
components:
  - ../../baukit/deploy/platform/components/product-gateway
```

## Parameters

A ConfigMap named `baukit-product-gateway` with `config.kubernetes.io/local-config: "true"` carries
them. It is not applied. The build fails without it.

```yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: baukit-product-gateway
  annotations:
    config.kubernetes.io/local-config: "true"
data:
  namespace: shop-testing          # tenant namespace and Gateway name
  apiHost: shop-testing.example.com
  webHost: shop-web-testing.example.com
  certificateSecret: platform-wildcard-tls
```

`certificateSecret` is a Secret in namespace `traefik`, so the listeners need no `ReferenceGrant`. It
must cover both hosts. A product without a web app still gets the `web` listener; nothing attaches
to it.

The chart's `route.parentRef` defaults to this Gateway (an empty name means the release namespace)
with listener `api`, and `web.route.sectionName` defaults to `web`. The generated GitOps overlays
name `<product>-testing` and `<product>-production`.
