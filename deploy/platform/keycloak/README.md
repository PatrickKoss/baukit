# Keycloak identity base

This optional base runs one Keycloak 26.8.4 (`quay.io/keycloak/keycloak`, pinned by digest) in the
`keycloak` namespace, with its database on the shared CNPG cluster. It is inert unless a cluster
overlay composes `deploy/platform/keycloak/`. Production products sign in with Clerk or WorkOS
(BK21); this base exists for shared non-production clusters such as a home lab, where each product
gets one realm.

It is a plain StatefulSet, not the Keycloak Operator. The operator needs about 18,000 lines of
vendored CRDs and a second controller pod (261 MiB on the old local cluster) for one instance, and a
StatefulSet passes the current Kyverno policy set without an exception.

## What the base ships

| Object | Purpose |
|---|---|
| `Namespace/keycloak` | PSA `restricted`, `baukit.dev/postgres-client` and `baukit.dev/ingress-backend` |
| `DatabaseRole/keycloak-owner`, `Database/keycloak` in `postgres` | the CNPG role and database, both `retain` |
| `StatefulSet/keycloak` | one pod, `start --optimized`, read-only root filesystem |
| `Service/keycloak` (8080), `Service/keycloak-management` (9000) | HTTP and the health/metrics port |
| `ServiceMonitor/keycloak` | scrapes `/metrics` on the management port |
| `Job/keycloak-realm-import` | keycloak-config-cli 6.5.1 (pinned by digest) applies the realm files |
| `ConfigMap/keycloak-realms` | generated, empty in the base; the overlay merges realm files into it |
| NetworkPolicies | default deny, DNS, the allows below |

Three init containers prepare the read-only pod. `wait-for-database` runs `select 1` against
database `keycloak` as the Keycloak user, every 2 s for up to 5 minutes, because the `Database` and
`DatabaseRole` apply together with the StatefulSet and CNPG creates them a few seconds later. It
uses the CNPG PostgreSQL image the platform already pins. `seed` copies the image's `lib/quarkus` into an
`emptyDir`, and `build` runs `kc.sh build` with the build-time options (PostgreSQL, health, metrics,
user event metrics, local cache) into it. The server then starts with `--optimized` and writes only
to its three `emptyDir` volumes. `KC_CACHE=local` keeps the single instance off JGroups, so the
namespace needs no clustering ports. Scaling past one replica needs a distributed cache and is out
of scope.

The alerts live in the platform observability pack (`deploy/observability-platform/alerts/keycloak.rules.yml`,
component `keycloak`). They select `container="keycloak"`, so they stay quiet on clusters without
this base. Scrape failures are covered by `BaukitPlatformTargetDown`.

## Overlay requirements

An overlay must:

- reconcile `cnpg` and the `postgres-cluster` instance first, through Flux `dependsOn`;
- create `keycloak-db-credentials` (type `kubernetes.io/basic-auth`, `username: keycloak_owner`
  and a generated `password`) in both `postgres` (for the `DatabaseRole`) and `keycloak` (for the
  pod);
- create `keycloak-bootstrap-admin` in `keycloak` with `username` and `password`. Keycloak creates
  the temporary master admin from it on the first start, and the import Job logs in with it;
- replace `KC_HOSTNAME` (`https://keycloak.example.invalid` in the base) with the public issuer
  origin, for example `https://id.lab.example.com`. Tokens carry this issuer;
- route the public host to `Service/keycloak` port 8080 through Traefik, and keep `/admin` behind an
  allowlist. The base ships no route;
- optionally create `keycloak-realm-secrets` in `keycloak`. The import Job mounts it at
  `/realm-secrets`, so a realm file reads a key as `$(file:UTF-8:/realm-secrets/NAME)`.

No credential reaches a container through its environment (`disallow-secrets-in-env`). The
`wait-for-database` init container writes the database and bootstrap admin credentials from the
mounted Secrets into `keycloak.conf` on a memory volume, which Keycloak reads as
`/opt/keycloak/conf/keycloak.conf`. The import Job reads the admin login as a Spring config tree.

Products that call Keycloak in cluster (JWKS, token exchange) label both their namespace and their
pods `baukit.dev/keycloak-client: "true"`. Everything else reaches it through Traefik.

## Realms

Each product's realm is one JSON file in `ConfigMap/keycloak-realms`. The overlay merges its files
into the base's generated ConfigMap:

```yaml
configMapGenerator:
  - name: keycloak-realms
    namespace: keycloak
    behavior: merge
    files:
      - product.json=realms/product.json
```

The generator's hash suffix lands in the Job's pod template, so any realm change gives the Job a new
spec, and Flux replaces it (`kustomize.toolkit.fluxcd.io/force: enabled`). keycloak-config-cli is
idempotent: it creates a missing realm and updates an existing one to match the file. It does not
delete realms whose file was removed. With no file it logs `keycloak-realms holds no realm file`
and exits 0.

Validate a realm for the shared cluster before it lands here:

```sh
python3 scripts/keycloak_policy.py --realm keycloak/realm.lab.json \
  --policy keycloak/realm-policy.lab.json --environment-class lab
```

The `lab` class rejects default, known and literal passwords (use `$(file:UTF-8:/realm-secrets/NAME)`), loopback and
plain-HTTP redirect URIs, public clients without PKCE S256, and an MCP audience mapper that does not
name the policy's `mcpResourceUrl`.

keycloak-config-cli imports `userProfile` only when the realm attribute `userProfileEnabled` is `"true"`. Without the
attribute it skips the profile and logs that at trace level only. The policy check rejects such a realm file.

## ServiceAccount tokens as client assertions

A confidential client can authenticate with the token Kubernetes issues to its pod, so no client secret
exists in a Secret or a realm file. The realm needs a `kubernetes` identity provider and a client that
names one ServiceAccount
([Keycloak 26.8.2, Kubernetes identity provider](https://www.keycloak.org/docs/26.8.2/server_admin/#_identity_broker_kubernetes)):

```json
{
  "identityProviders": [
    {
      "alias": "cluster",
      "providerId": "kubernetes",
      "enabled": true,
      "config": {"issuer": "https://kubernetes.default.svc.cluster.local"}
    }
  ],
  "clients": [
    {
      "clientId": "app",
      "publicClient": false,
      "clientAuthenticatorType": "federated-jwt",
      "serviceAccountsEnabled": true,
      "directAccessGrantsEnabled": false,
      "attributes": {
        "jwt.credential.issuer": "cluster",
        "jwt.credential.sub": "system:serviceaccount:app-testing:app"
      }
    }
  ]
}
```

- `config.issuer` is the issuer of the cluster's tokens, the `iss` claim. k3s uses the value above
  unless the API server gets another `--service-account-issuer`.
- `jwt.credential.issuer` is the alias of the identity provider, and `jwt.credential.sub` the only
  ServiceAccount the client accepts.
- Name a ServiceAccount in one client only. Keycloak finds the client by the token's issuer and subject, and
  [refuses the login when two enabled clients match](https://github.com/keycloak/keycloak/blob/26.8.2/services/src/main/java/org/keycloak/cache/DefaultAlternativeLookupProvider.java).
- The app chart mounts the token with `serviceAccount.projectedToken.enabled: true`. Its `audience`
  is the issuer URL of the realm, such as `https://id.lab.example.com/realms/app`. Keycloak refuses a
  token with any other audience.
- The backend reads the file with `client_assertion_file` of `baukit-auth`.
- A client that introspects tokens must be in their audience. Add an `oidc-audience-mapper` with
  `included.client.audience` set to its client ID.

Keycloak reads the issuer's keys from the API server, which the base does not allow. The overlay adds
the component `../components/keycloak-cluster-issuer`, and `node-cidr` with the cluster's
`baukit-cluster-network` ConfigMap, as `../components/network-policy/README.md` describes:

```yaml
components:
  - ../../platform/components/keycloak-cluster-issuer
  - ../../platform/components/network-policy/node-cidr
```

The component gives the server container, and no init container, a token of its own ServiceAccount
`keycloak` and the cluster's CA, and opens egress to the node CIDR on 6443. No role is bound to the
account. Kubernetes lets every ServiceAccount read the issuer's discovery document and keys through
`system:service-account-issuer-discovery`.

An existing realm keeps its client authentication flow. If the flow has no "Signed JWT - Federated"
step, add it, or Keycloak refuses the client with `invalid_client`. Keycloak still generates a random
secret for the client in its own database. The client does not accept it while its authenticator is
`federated-jwt`.

Anyone who copies a token can use it until it expires, and Keycloak accepts it more than once. Keep
`expirationSeconds` short.

## NetworkPolicy

| Policy | Allows |
|---|---|
| `allow-keycloak-ingress` | 8080 from Traefik, the import Job, and pods labelled `baukit.dev/keycloak-client` in namespaces with the same label |
| `allow-prometheus-scrape` | 9000 from Prometheus in `observability` |
| `allow-keycloak-postgres-egress` | Keycloak to CNPG instances in `postgres` on 5432 |
| `allow-realm-import-egress` | the import Job to Keycloak on 8080 |
| `allow-keycloak-issuer-egress` | Keycloak to the node CIDR on 6443, only with `components/keycloak-cluster-issuer` |

The postgres side admits Keycloak through `baukit.dev/postgres-client` on the namespace and the pod.

## Resources

The pod requests 100m CPU and 640 MiB and may use 1 CPU and 1 GiB; the heap is 60% of the limit
(`JAVA_OPTS_KC_HEAP`). See `../local-footprint.md` for the platform-e2e measurement. The startup
probe allows 5 minutes, because the first start migrates the empty database.

## Overlay composition

```yaml
apiVersion: kustomize.toolkit.fluxcd.io/v1
kind: Kustomization
metadata:
  name: keycloak
  namespace: flux-system
spec:
  dependsOn:
    - name: postgres
    - name: observability
    - name: kyverno-policies
  interval: 10m
  retryInterval: 30s
  timeout: 15m
  path: ./clusters/lab/keycloak
  prune: true
  wait: true
  sourceRef:
    kind: GitRepository
    name: platform
```

`clusters/lab/keycloak` is the overlay directory that references this base, merges the realm files
and patches `KC_HOSTNAME`. `e2e/overlay/components/keycloak` is a working example.
