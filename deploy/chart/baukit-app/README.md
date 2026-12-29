# Baukit application chart

`baukit-app` is the reusable workload chart for a Baukit product. A product pins this chart as a Helm dependency and keeps only thin environment-specific values files. It creates one API Deployment, an optional worker Deployment, a pre-release migration Job, an opt-in seed Job, and optional direct or Sentinel-HA Redis for expendable product state. Each application process has its own runtime image.

The migration hook only starts the migrate process. Advisory locking, lock timeout, and expand/migrate/contract compatibility remain application responsibilities; the API never runs migrations implicitly.

## Use as a dependency

No workflow publishes this chart to a Helm or OCI registry. A product's Flux
`HelmRelease` loads it from the baukit Git repository at a release tag. The
generated backend writes both objects, in
`templates/backend/deploy/gitops/base/chart-source.yaml` and `helmrelease.yaml`:

```yaml
apiVersion: source.toolkit.fluxcd.io/v1
kind: GitRepository
metadata:
  name: baukit
spec:
  interval: 1h
  url: https://github.com/PatrickKoss/baukit.git
  ref:
    tag: v<baukit version>
  ignore: |
    /*
    !/deploy/chart/baukit-app/
---
apiVersion: helm.toolkit.fluxcd.io/v2
kind: HelmRelease
metadata:
  name: shop
spec:
  chart:
    spec:
      chart: ./deploy/chart/baukit-app
      reconcileStrategy: Revision
      sourceRef:
        kind: GitRepository
        name: baukit
```

Product settings go under `spec.values` in the `HelmRelease`. The repository example at [`../examples/minimal-api-values.yaml`](../examples/minimal-api-values.yaml) can also be rendered directly:

```sh
helm template minimal-api . -f ../examples/minimal-api-values.yaml
```

## Images

Every image needs `image.tag` or `image.digest`. The chart has no default tag, and `latest` fails both the schema and the render. With `digest` set (`sha256:` plus 64 hex characters) the chart renders `repository:tag@digest`, or `repository@digest` without a tag. The runtime pulls by the digest; the tag keeps the reference readable. Generated products write the placeholder tag `0.0.0-unset`; the release pipeline replaces it with the built tag or sets the digest, for example `--set api.image.tag=$GIT_SHA`.

`values.schema.json` describes every value. Unknown keys fail `helm lint`, `helm template` and `helm install`.

## Runtime contract

For `product: minimal-api`, the chart normalizes the configuration prefix to `MINIMAL_API`. It injects `MINIMAL_API_ENVIRONMENT`, `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_TRACES_SAMPLER` and `OTEL_TRACES_SAMPLER_ARG` when configured, listener/drain values such as `MINIMAL_API__HTTP__PORT`, and every entry in `config.overrides` as `MINIMAL_API__<KEY>`. Override keys are suffixes, so `DATABASE__MAX_CONNECTIONS` becomes `MINIMAL_API__DATABASE__MAX_CONNECTIONS`.

`config.secretDelivery` picks how the API, worker, migration and seed processes get their secrets. `files`, the default, mounts the Secrets in one read-only volume at `/etc/baukit/secrets` and sets `<PREFIX>_SECRETS_DIR`, which `baukit-config` reads. `env` uses `envFrom` for `config.existingSecretRefs` and `secretKeyRef` for the database URL, the browser-session keyring and the receiver secret. The platform policy `disallow-secrets-in-env` reports both.

A process reads its environment once, so with `env` a changed secret needs a restart. With `files` the kubelet updates the volume, and a process that runs `baukit_runtime::reload_secrets` uses the new value of each `LiveSecret` field within the kubelet's sync period plus ten seconds. Other settings still need a restart. A file that did not exist at startup has no effect until a restart either, so keep optional keys such as the previous receiver secret in the Secret at all times and give them the current value outside a rotation. The kubelet never updates a `subPath` mount. The chart mounts no secret with one, so do not add a `subPath` for a secret in `*.volumeMounts`.

A Secret that another controller writes has its own key names. cert-manager always writes `tls.crt`, `tls.key` and `ca.crt`. Map them with `items`:

```yaml
config:
  existingSecretRefs:
    - name: shop-runtime
    - name: redis-client
      items:
        - key: tls.crt
          path: SHOP__RATE_LIMIT__REDIS_CREDENTIALS__CERT
        - key: tls.key
          path: SHOP__RATE_LIMIT__REDIS_CREDENTIALS__KEY
        - key: ca.crt
          path: redis-ca.crt
```

A `path` that is a full variable name becomes that setting. The loader ignores any other file, and a setting that takes a file name can point at it, such as `config.overrides.RATE_LIMIT__REDIS_CA_FILE: /etc/baukit/secrets/redis-ca.crt`. The kubelet updates mapped files after a renewal like the others. Kubernetes rejects a Deployment that maps two keys to one `path`. Every process of the release that gets secrets mounts the files.

`config.existingSecretRefs` goes to every process. A Secret that only one process needs goes into `existingSecretRefs` of that process, with the same fields. `api`, `worker`, `migration`, `maintenance` and `seed` have the key, and no other process mounts the Secret. MCP runs inside the API process, so its Secrets go to `api`.

```yaml
worker:
  existingSecretRefs:
    - name: shop-mail-provider
```

When a process gets the same file name from both lists, its own list wins.

Set `config.secretDelivery: env` while one of these is true:

- An image the environment pins was built with a `baukit-config` that does not read `<PREFIX>_SECRETS_DIR`. It would start without its secrets. Set `env` in the overlay of that environment until it runs the new image.
- A program in the image reads a key of `config.existingSecretRefs` with `getenv`, or a key lacks the `<PREFIX>__` prefix. The loader ignores files without the prefix. Rename the key and read it through the configuration.

`baukit check security` fails on `secretDelivery: env` until `[security.env-secrets]` in `baukit-check.toml` names the values file and the reason.

Before you drop `env`, also move `secretKeyRef` entries from `api.env`, `worker.env`, `migration.env` and `seed.env` into a Secret that `config.existingSecretRefs` or the `existingSecretRefs` of that process lists.

`serviceAccount.projectedToken` gives the API and the worker a token of the release's ServiceAccount for one service outside the API server, such as an identity provider that accepts it as a client assertion. The token is in `/var/run/secrets/baukit/serviceaccount/token`. `audience` names the service that accepts it and has no default. The kubelet replaces the file before `expirationSeconds` pass, so read it on each use. It needs no `automountToken`, which stays `false`, and the platform policy `disallow-sa-token-automount` admits it. Anyone who copies a token can use it until it expires.

This chart deliberately has no value that accepts secret contents; create encrypted Secret manifests separately with SOPS/age. Process `env` entries are appended after chart-managed entries and should not redefine those names.

Set `redis.enabled=true` to create Redis for application-level rate limiting or other expendable product state. With the default `redis.replicas=1`, products use `redis://<release>-redis:6379`. With an odd replica count of at least three, the chart creates a Redis/Sentinel StatefulSet and products use `redis+sentinel://<release>-redis-sentinel:26379/mymaster`. For example, release `minimal-api` uses `redis://minimal-api-redis:6379` in direct mode or `redis+sentinel://minimal-api-redis-sentinel:26379/mymaster` in HA mode. A value of 2 or any even replica count is rejected because Sentinel requires a reliable majority. The application-side store switches solely on the URL scheme. The chart injects rate-limit variables only through `backing.redis.mode`.

`backing` picks Postgres and Redis per environment and keeps the variable names fixed. `backing.postgres.mode=shared` labels pods `baukit.dev/postgres-client` and allows egress to `postgres/postgres-cluster`; the URL stays in `config.existingSecretRefs`. `dedicated` reads `<PREFIX>__DATABASE__URL` from key `uri` of Secret `<backing.postgres.dedicated.clusterName>-app` (default `<release>-postgres`), or from `backing.postgres.dedicated.urlSecretRef` for every process except the migrate Job, and allows egress to that cluster; the CNPG Cluster itself lives outside the release, because the pre-install migration hook needs the database first. `backing.redis.mode=shared` labels the API `baukit.dev/redis-client` and allows egress to `platform-redis` on 26379 and 6379, with the URL in an existing Secret; `dedicated` turns on the chart's Redis and sets `<PREFIX>__RATE_LIMIT__REDIS_URL` to it. Both Redis modes set `<PREFIX>__RATE_LIMIT__REDIS_KEY_NAMESPACE` on the API to `backing.redis.keyNamespace`, default `<product>-<deploymentEnvironment>:`. The worker gets no Redis access by default. A product whose worker uses Redis sets `worker.redis.enabled: true`, and the worker then gets the same URL, key namespace, label and egress, and the chart's Redis admits it. Migration and seed Jobs never get Redis.

Persistence is disabled in both modes: Redis data, Sentinel configuration, and scratch paths use `emptyDir` volumes, with no PVC. HA replication covers individual pod loss, but a full StatefulSet restart resets all rate-limit buckets. This is acceptable only for expendable state.

Kubernetes metadata carries `app.kubernetes.io/part-of` and `baukit.dev/product` for the telemetry `product` identity, plus `app.kubernetes.io/component` and `baukit.dev/process` for `api`, `worker`, `migrate`, `seed`, or the optional `redis` component. The application continues to own OpenTelemetry resource attributes such as `service.name=<product>-<process>` and its build version/commit.

### Rotated database passwords

`backing.postgres.passwordSecretRef.name` names a Secret with the keys `username` and `password`. The process
reads both as files, so it follows a rotation without a restart. Take the login out of every URL the release
uses, also out of `backing.postgres.shared.directUrlSecretRef`, because `baukit-config` refuses a URL with a
login next to it:

```yaml
backing:
  postgres:
    mode: shared
    passwordSecretRef:
      name: platform-db-shop-app
config:
  existingSecretRefs:
    # SHOP__DATABASE__URL: postgres://postgres-cluster-pooler-rw.postgres.svc:5432/shop?sslmode=require
    - name: shop-runtime
```

The chart does not care who writes the Secret. On the baukit platform,
`deploy/platform/components/tenant-database` does. For a managed or self-hosted PostgreSQL, leave `mode` empty,
admit the server with `networkPolicy`, and let your own tool write the two keys, for example External Secrets
Operator from your provider's secret store. Such a tool changes the password on the server first and then the
Secret, and it keeps the old password valid until the pods have the new one. The kubelet takes up to 90 seconds
to refresh the file, and the process another 15. PostgreSQL keeps one password per role, so switch between two
roles that take turns. `username` may change with every rotation, and the pod never sees the name of one role
with the password of the other.

The migration Job then needs `backing.postgres.shared.directUrlSecretRef`. It acts as the role that owns the
database if its login may, and a pooler in transaction mode does not keep that setting.

### A login of its own for the migrations

A process that is taken over can do what its database login can. Give the processes a login that cannot change tables,
and name a second login for the migrate Job only:

```yaml
backing:
  postgres:
    mode: shared
    passwordSecretRef:
      name: platform-db-shop-app
    shared:
      directUrlSecretRef:
        name: shop-db-direct  # postgres://postgres-cluster-rw.postgres.svc:5432/shop?sslmode=require
      migration:
        passwordSecretRef:
          name: platform-db-shop-migrate
```

`migration.clientCertificateSecretRef` takes a client certificate instead of the password. `migration.urlSecretRef` names
another URL, and that URL may carry the login itself when neither of the other two is set. The seed Job keeps the login of the worker.
With all three empty, the Job connects as before.

The app login needs grants on the tables, also on those that a later migration creates. "What each login can do" in
`deploy/platform/components/tenant-database/README.md` has the statements, and "Move a database whose logins own the
schema" there has the order for a database that exists.

With `mode: dedicated`, `migration` sits under `backing.postgres.dedicated`. CNPG's Secret `<clusterName>-app` holds the
login that owns the database. Leave `migration` empty and the Job keeps it. Then give the processes a second login:

```yaml
backing:
  postgres:
    mode: dedicated
    passwordSecretRef:
      name: shop-db-app  # keys username and password of the app login
    dedicated:
      urlSecretRef:
        name: shop-db-url  # postgres://shop-postgres-rw:5432/shop?sslmode=require
```

`urlSecretRef` alone works too when its URL carries the login. You create that login, for example with `managed.roles` of
the CNPG Cluster. To go back, empty `urlSecretRef` and `passwordSecretRef`. The processes then use the owner's login again.

### Client certificate for direct connections

`backing.postgres.shared.clientCertificateSecretRef.name` names a Secret with the keys `username`, `tls.crt` and
`tls.key`. The worker, the seed Job and, unless they have a login of their own, the migrations then log in with that
certificate and follow a renewal without a restart. It needs `directUrlSecretRef`, because PgBouncer does not pass a client certificate on, and
`config.secretDelivery: files`. The render fails without either. The API keeps the password from
`passwordSecretRef`, and so does its notification listener, because one process has one database login. On the baukit platform,
`deploy/platform/components/tenant-database-certificate` keeps the Secret.

While the Secret or one of its keys is missing, the pod stays in `ContainerCreating` and is not ready. The
volume carries the Secret's name, so the event starts with `MountVolume.SetUp failed for volume
"baukit-secrets-platform-db-shop-app"` and lists the missing keys. The pod starts on its
own once the keys are there.

## Networking and scraping

Only the API and web Services are route backends. The private ops Service exposes the ops container port inside the cluster and no route references it. Liveness uses `/healthz`, readiness uses `/readyz`, and Prometheus uses `/metrics`.

Annotation discovery is enabled on ops Services by default. Set `opsService.prometheusScrape.enabled=false` (and the worker equivalent) if the collector does not use annotations. `serviceMonitor.enabled=true` offers an alternative for Prometheus Operator installations; the template is emitted only when the cluster advertises `monitoring.coreos.com/v1/ServiceMonitor`. Those monitors attach the bounded `product`, `<product>-<process>` `service`, and `environment` discovery labels required by the shared dashboards. They set `honorLabels: false`, so an application label that clashes with a target label, such as `namespace`, arrives as `exported_<name>`; the platform's tenant policy refuses `honorLabels: true`. Worker metrics use `job_kind` for the handler type, separate from the Prometheus scrape `job`. The chart ships no CRDs.

NetworkPolicy is enabled by default and selects every process in the release. It denies all ingress and egress, then allows the configured Traefik pods to the API port, configured Prometheus pods to ops ports, DNS to CoreDNS, and the release-wide `networkPolicy.additionalEgress` rules. When Redis is enabled, a separate rule permits only this release's API pods, and its worker pods with `worker.redis.enabled`, to reach Redis on TCP port `6379`; HA mode also permits their access to Sentinel on `26379` and Redis pods to communicate with each other on both ports for replication and Sentinel gossip. No other Redis ingress is admitted by the chart. With `flags.enabled`, the same pattern admits the API and an enabled worker to flagd on the OFREP port and nothing else. Each process also has `networkPolicy.additionalEgress`; those rules select only that process, so worker Git access need not open the API.

Ingress beyond Traefik and Prometheus goes in `networkPolicy.additionalIngress`, a raw NetworkPolicy ingress-rule list. The release-wide list admits its sources to every process; `api.networkPolicy.additionalIngress` and `worker.networkPolicy.additionalIngress` admit them to that process only. Each non-empty list renders its own policy, so an agent namespace reaching a gRPC listener on the API opens nothing on the worker:

```yaml
api:
  networkPolicy:
    additionalIngress:
      - from:
          - namespaceSelector:
              matchLabels:
                example.dev/agents: "true"
        ports:
          - protocol: TCP
            port: 50051
```

The defaults assume the Traefik base from `deploy/platform/traefik` (release `traefik` in namespace `traefik`), Prometheus in `observability`, and CoreDNS in `kube-system`; products must adjust selectors and add database, OTLP, identity-provider, and external-service destinations.

Most CNIs can apply the pod-selected CoreDNS rule. K3s installations may enforce policy against the DNS Service IP before destination NAT, which prevents that selector from matching. Set `networkPolicy.dns.k3sCompatible=true` to add a destination-independent rule restricted to TCP/UDP port 53. This trades destination restriction for working DNS and is intentionally opt-in.

## Values

### Identity, security, and configuration

| Value | Default | Description |
|---|---:|---|
| `nameOverride` | `""` | Override the chart name used in resource names and labels. |
| `fullnameOverride` | `""` | Override the complete release-scoped resource-name prefix. |
| `product` | `minimal-api` | Stable product identity used in labels and as the default config prefix. |
| `deploymentEnvironment` | `local` | `local`, `testing`, `staging`, or `production`; injected as `<APP>_ENVIRONMENT`. |
| `imagePullSecrets` | `[]` | Pod-level existing image-pull Secret references, typically for GHCR. |
| `podLabels` | `{}` | Extra labels added to every process pod. Do not overwrite selector labels. |
| `podAnnotations` | `{}` | Extra annotations added to every process pod. |
| `podSecurityContext.runAsNonRoot` | `true` | Require all process containers to run as a non-root user. |
| `podSecurityContext.seccompProfile.type` | `RuntimeDefault` | Pod seccomp profile. |
| `containerSecurityContext.allowPrivilegeEscalation` | `false` | Prevent privilege escalation. |
| `containerSecurityContext.readOnlyRootFilesystem` | `true` | Make each process root filesystem read-only. |
| `containerSecurityContext.capabilities.drop` | `[ALL]` | Linux capabilities dropped from every process. |
| `containerSecurityContext.runAsNonRoot` / `seccompProfile.type` | `true` / `RuntimeDefault` | Repeat the pod fields on every container, so a namespace label change cannot loosen them. |
| `serviceAccount.create` | `true` | Create a ServiceAccount for the release; every pod uses it. It is a `pre-install,pre-upgrade` hook so the migration Job can use it, so `helm uninstall` leaves it behind. |
| `serviceAccount.name` | `""` | ServiceAccount name. Empty uses the release full name; required when `create` is false. |
| `serviceAccount.annotations` | `{}` | Annotations on the created ServiceAccount. |
| `serviceAccount.automountToken` | `false` | Mount the service-account token into pods. |
| `serviceAccount.projectedToken.enabled` | `false` | Mount a token for one external service into the API and worker, at `/var/run/secrets/baukit/serviceaccount/token`. |
| `serviceAccount.projectedToken.audience` | `""` | The service that accepts the token. Required when enabled. |
| `serviceAccount.projectedToken.expirationSeconds` | `3600` | Token lifetime, from 600 to 3600. |
| `topologySpread.maxSkew` / `whenUnsatisfiable` | `1` / `ScheduleAnyway` | Spread on `kubernetes.io/hostname` for every replicated process. `ScheduleAnyway` never blocks scheduling on one node; multi-node overlays set `DoNotSchedule`. There is no switch to turn the spread off. |
| `revisionHistoryLimit` | `3` | Old ReplicaSets kept per Deployment and StatefulSet; at most 5. |
| `priorityClassName` | `tenant-standard` | Priority class on every pod. Empty sets none, which `require-priorityclass-production` denies in production tenants. |
| `allowedPriorityClasses` | `[tenant-standard]` | Classes `priorityClassName` may name; any other name fails rendering. |
| `tmpVolume.sizeLimit` | `64Mi` | `sizeLimit` of the `/tmp` `emptyDir` in every chart container. |
| `config.envPrefix` | `""` | Explicit application config prefix; empty derives it from `product`. |
| `config.otlpEndpoint` | `""` | Value for `OTEL_EXPORTER_OTLP_ENDPOINT`; omitted when empty. |
| `config.tracesSampler` | `""` | Value for `OTEL_TRACES_SAMPLER`: `always_on`, `always_off`, `traceidratio`, `parentbased_always_on`, `parentbased_always_off` or `parentbased_traceidratio`; omitted when empty. |
| `config.tracesSamplerArg` | `""` | Value for `OTEL_TRACES_SAMPLER_ARG`, the ratio from 0 to 1 for the ratio samplers; omitted when empty. |
| `config.overrides` | `{}` | Non-secret config suffix/value map rendered with the `<APP>__` prefix. |
| `config.secretDelivery` | `files` | `files` mounts secrets and sets `<PREFIX>_SECRETS_DIR`. `env` passes them as environment variables, which a process cannot reload. |
| `config.existingSecretRefs` | `[]` | Existing Secrets for every process, whose keys are full variable names, with required `name` and optional `optional`. |
| `config.existingSecretRefs[].items` | unset | Maps Secret keys to file names in `/etc/baukit/secrets`, as `key` and `path`. Only the listed keys are mounted. Needs `config.secretDelivery: files`. |
| `dataKeys.rootKeySecretRef.name` | `""` | Existing Secret with the root key that wraps the data keys in PostgreSQL. Only the API and the worker receive it. Empty disables injection. |
| `dataKeys.rootKeySecretRef.key` | `current` | Secret key injected as `<APP>__DATA_KEYS__ROOT_KEY`. |
| `dataKeys.rootKeySecretRef.previousKey` | `""` | Optional second key injected as `<APP>__DATA_KEYS__PREVIOUS_ROOT_KEY`, so a root key change needs no restart. Outside a change it holds the same value as `key`. |
| `platform.receiverSecretRef.name` | `""` | Existing receiver HMAC Secret. Empty disables injection. With `secretDelivery: env` only the API receives it; with `files` every backend process does. |
| `platform.receiverSecretRef.key` | `receiver-secret` | Secret key injected as `<APP>__PLATFORM__RECEIVER_SECRET`. |
| `platform.receiverSecretRef.previousKey` | `""` | Optional second key injected as `<APP>__PLATFORM__PREVIOUS_RECEIVER_SECRET`. Outside a rotation it holds the same value as `key`. |

Every application pod also mounts a sized `emptyDir` at `/tmp`, so libraries that write temp files keep working with a read-only root filesystem. Do not add a `tmp` volume or a `/tmp` mount in values: the render fails, because it would duplicate the chart's own. An `emptyDir` in `*.volumes` without `sizeLimit` fails rendering too.

The pod and container security-context maps can be replaced when an image needs a numeric `runAsUser`, writable volume mounts, or another seccomp policy; weakening them should be a deliberate product decision.

### API

| Value | Default | Description |
|---|---:|---|
| `api.replicas` | `1` | API replicas when HPA is disabled. With `canary.enabled`, Flagger ignores it, so values above 1 need `autoscaling.enabled=true`. |
| `api.image.repository` | `ghcr.io/example/minimal-api` | API-only image repository. |
| `api.image.tag` / `api.image.digest` | `""` / `""` | API image tag or `sha256:` digest; one is required and `latest` is rejected. |
| `api.image.pullPolicy` | `IfNotPresent` | API image pull policy. |
| `api.command` / `api.args` | `[]` / `[]` | Optional container entrypoint and arguments. |
| `api.env` | `[]` | Raw API container environment entries; put secrets in `config.existingSecretRefs`, never inline. |
| `api.existingSecretRefs` | `[]` | Existing Secrets that only the API, MCP included gets, with the fields of `config.existingSecretRefs`. |
| `api.volumes` / `api.volumeMounts` | `[]` / `[]` | API-only pod volumes and matching container mounts. |
| `api.networkPolicy.additionalIngress` | `[]` | Ingress rules admitted only to API pods. |
| `api.networkPolicy.additionalEgress` | `[]` | Egress rules added only for API pods. |
| `api.ports.http` / `api.ports.ops` | `8080` / `9090` | Public API and private operations listener ports. |
| `api.terminationGracePeriodSeconds` | `45` | Pod grace period. `SHUTDOWN__DRAIN_TIMEOUT` is this value minus `api.preStopSleepSeconds` minus 5 s for the telemetry flush and exit, 35 s by default. Rendering fails when nothing is left for the drain. |
| `api.preStopSleepSeconds` | `5` | `preStop` sleep that keeps the API serving while endpoints drop. |
| `api.strategy.maxUnavailable` / `api.strategy.maxSurge` | `0` / `1` | RollingUpdate availability controls. A `maxUnavailable` of `100%` or at least the replica count fails rendering. `worker.strategy` and `web.strategy` work the same way. |
| `api.resources.requests.cpu` / `memory` / `ephemeral-storage` | `50m` / `128Mi` / `64Mi` | Requests. |
| `api.resources.limits.memory` / `ephemeral-storage` | `128Mi` / `256Mi` | Limits. Memory must equal the request and a CPU limit fails the schema. |
| `api.startupProbe.enabled` | `true` | Probe ops `/healthz` until the process starts, before liveness takes over. Turning it off while `api.livenessProbe.enabled` is on fails rendering. |
| `api.startupProbe.periodSeconds` / `timeoutSeconds` / `failureThreshold` | `5` / `2` / `30` | Startup timing; the default allows 150 s to boot. |
| `api.livenessProbe.enabled` | `true` | Enable ops `/healthz` liveness probing. |
| `api.livenessProbe.initialDelaySeconds` / `periodSeconds` / `timeoutSeconds` / `failureThreshold` | `5` / `10` / `2` / `3` | Liveness timing and failure threshold. |
| `api.readinessProbe.enabled` | `true` | Enable ops `/readyz` readiness probing. |
| `api.readinessProbe.initialDelaySeconds` / `periodSeconds` / `timeoutSeconds` / `failureThreshold` | `2` / `5` / `4` / `3` | Readiness timing and failure threshold. The 4 s timeout sits above the 2 s readiness check, so a slow database reports not ready instead of timing out the probe. |
| `api.nodeSelector` / `api.affinity` / `api.tolerations` | `{}` / `{}` / `[]` | API scheduling controls. |
| `api.podDisruptionBudget.minAvailable` / `maxUnavailable` | `""` / `""` | The API always gets a `policy/v1` PodDisruptionBudget with `unhealthyPodEvictionPolicy: AlwaysAllow` when `api.replicas > 1` or the HPA's `maxReplicas > 1`. Set at most one field, as an integer or a percentage such as `50%`. Neither means `maxUnavailable: 1`; both fail rendering, and so do a `minAvailable` at or above the replica count (the HPA minimum under autoscaling) and a `maxUnavailable` of zero. |

### Worker and release Jobs

| Value | Default | Description |
|---|---:|---|
| `worker.enabled` / `worker.replicas` | `false` / `1` | Enable the optional worker Deployment and set replicas. |
| `worker.singleInstance` | `false` | Annotate the worker Deployment `baukit.dev/single-instance: "true"` and roll it out with `Recreate`, so a release ends the old pod before it starts the new one. `worker.strategy` does not apply, and more than one replica fails rendering. See [A worker that runs once](#a-worker-that-runs-once). |
| `worker.image.repository` / `tag` / `digest` / `pullPolicy` | `ghcr.io/example/minimal-worker` / `""` / `""` / `IfNotPresent` | Worker-only image settings. |
| `worker.command` / `worker.args` | `[]` / `[]` | Optional worker entrypoint and arguments. |
| `worker.env` | `[]` | Raw worker container environment entries. |
| `worker.existingSecretRefs` | `[]` | Existing Secrets that only the worker gets, with the fields of `config.existingSecretRefs`. |
| `worker.volumes` / `worker.volumeMounts` | `[]` / `[]` | Worker-only pod volumes and matching mounts, such as an `emptyDir` scratch workspace. |
| `worker.networkPolicy.additionalIngress` | `[]` | Ingress rules admitted only to worker pods. |
| `worker.networkPolicy.additionalEgress` | `[]` | Egress rules added only for worker pods. |
| `worker.redis.enabled` | `false` | Opt in to give the worker the backing Redis the API gets: URL, key namespace, client label and network path. |
| `worker.ops.enabled` / `worker.ops.port` | `true` / `9090` | Enable the worker ops listener, probes, and private ops Service. |
| `worker.terminationGracePeriodSeconds` | `60` | Worker pod grace period. `SHUTDOWN__DRAIN_TIMEOUT` is this value minus `worker.preStopSleepSeconds` (with ops on) minus 15 s, 40 s by default, which leaves time to release leases and flush telemetry before SIGKILL. Rendering fails when nothing is left for the drain. |
| `worker.preStopSleepSeconds` | `5` | `preStop` sleep while the worker ops endpoints drop. Only with `worker.ops.enabled`. |
| `worker.resources.requests.cpu` / `memory` / `ephemeral-storage` | `50m` / `128Mi` / `64Mi` | Requests. |
| `worker.resources.limits.memory` / `ephemeral-storage` | `128Mi` / `256Mi` | Limits. Memory must equal the request and a CPU limit fails the schema. |
| `worker.startupProbe.enabled` | `true` | Probe ops `/healthz` until the process starts, before liveness takes over. |
| `worker.startupProbe.periodSeconds` / `timeoutSeconds` / `failureThreshold` | `5` / `2` / `30` | Startup timing; the default allows 150 s to boot. |
| `worker.livenessProbe.enabled` | `true` | Probe worker `/healthz` when worker ops is enabled. |
| `worker.livenessProbe.initialDelaySeconds` / `periodSeconds` / `timeoutSeconds` / `failureThreshold` | `5` / `10` / `2` / `3` | Worker liveness settings. |
| `worker.readinessProbe.enabled` | `true` | Probe worker `/readyz` when worker ops is enabled. |
| `worker.readinessProbe.initialDelaySeconds` / `periodSeconds` / `timeoutSeconds` / `failureThreshold` | `2` / `5` / `4` / `3` | Worker readiness settings. |
| `worker.nodeSelector` / `worker.affinity` / `worker.tolerations` | `{}` / `{}` / `[]` | Worker scheduling controls. |
| `worker.podDisruptionBudget.minAvailable` / `maxUnavailable` | `""` / `""` | The worker gets a budget when it runs with `worker.replicas > 1`. Set at most one field, as for the API budget. |
| `migration.enabled` | `true` | Create the `pre-install,pre-upgrade` migration hook Job. |
| `migration.image.repository` / `tag` / `digest` / `pullPolicy` | `ghcr.io/example/minimal-migrate` / `""` / `""` / `IfNotPresent` | Migrator-only image settings. |
| `migration.command` / `migration.args` | `[/app/migrate]` / `[]` | Migrator entrypoint and arguments. |
| `migration.env` | `[]` | Raw migration container environment entries. |
| `migration.existingSecretRefs` | `[]` | Existing Secrets that only the migration Job gets, with the fields of `config.existingSecretRefs`. |
| `migration.volumes` / `migration.volumeMounts` | `[]` / `[]` | Migration Job pod volumes and matching mounts. |
| `migration.networkPolicy.additionalEgress` | `[]` | Egress rules selecting migration pods. The policies that select only the migrate Job are hooks: Helm creates them before the Job and deletes them after it. The DNS rule belongs to the release, so in a namespace that denies egress by default the first install needs a DNS policy from the namespace. |
| `migration.backoffLimit` / `migration.activeDeadlineSeconds` | `2` / `600` | Migration retry and deadline bounds. |
| `migration.ttlSecondsAfterFinished` | `86400` | Delete a finished migration Job after a day. |
| `migration.resources.requests.cpu` / `memory` / `ephemeral-storage` | `50m` / `128Mi` / `64Mi` | Requests. |
| `migration.resources.limits.memory` / `ephemeral-storage` | `128Mi` / `256Mi` | Limits. Memory must equal the request and a CPU limit fails the schema. |
| `maintenance.enabled` | `false` | Run the purge binary of the API image as a CronJob. Leave it off when `worker.enabled` is true, because the worker runs the same maintenance daily. |
| `maintenance.schedule` | `17 3 * * *` | Cron expression in UTC. Runs never overlap. |
| `maintenance.command` | `[/app/purge]` | Purge entrypoint. The image comes from `api.image`. |
| `maintenance.env` | `[]` | Raw container environment entries. |
| `maintenance.existingSecretRefs` | `[]` | Existing Secrets that only the maintenance CronJob gets, with the fields of `config.existingSecretRefs`. |
| `maintenance.networkPolicy.additionalEgress` | `[]` | Egress rules added only for maintenance pods. |
| `maintenance.backoffLimit` / `maintenance.activeDeadlineSeconds` | `1` / `1800` | Retry and deadline bounds of one run. |
| `maintenance.ttlSecondsAfterFinished` | `86400` | Delete a finished run after a day. |
| `maintenance.resources.requests.cpu` / `memory` / `ephemeral-storage` | `50m` / `128Mi` / `64Mi` | Requests. |
| `maintenance.resources.limits.memory` / `ephemeral-storage` | `128Mi` / `256Mi` | Limits. Memory must equal the request and a CPU limit fails the schema. |
| `seed.enabled` / `seed.allowProduction` | `false` / `false` | Enable post-release seeding; production also requires an explicit safety override. |
| `seed.image.repository` / `tag` / `digest` / `pullPolicy` | `ghcr.io/example/minimal-seed` / `""` / `""` / `IfNotPresent` | Seed-only image settings. |
| `seed.command` / `seed.args` | `[/app/seed]` / `[]` | Seed entrypoint and arguments. |
| `seed.env` | `[]` | Raw seed container environment entries. |
| `seed.existingSecretRefs` | `[]` | Existing Secrets that only the seed Job gets, with the fields of `config.existingSecretRefs`. |
| `seed.volumes` / `seed.volumeMounts` | `[]` / `[]` | Seed Job pod volumes and matching mounts. |
| `seed.networkPolicy.additionalEgress` | `[]` | Egress rules added only for seed pods. |
| `seed.backoffLimit` / `seed.activeDeadlineSeconds` | `1` / `600` | Seed retry and deadline bounds. |
| `seed.ttlSecondsAfterFinished` | `86400` | Delete a finished seed Job after a day. |
| `seed.resources.requests.cpu` / `memory` / `ephemeral-storage` | `50m` / `128Mi` / `64Mi` | Requests. |
| `seed.resources.limits.memory` / `ephemeral-storage` | `128Mi` / `256Mi` | Limits. Memory must equal the request and a CPU limit fails the schema. |

A budget limits voluntary evictions such as node drains. It does not stop a rolling update, which `api.strategy` controls. A single replica gets no budget and no spread, because any budget on one pod either blocks every drain or protects nothing. A replicated process always gets both, and values cannot drop them. Sentinel Redis (three or more replicas) gets a budget with `maxUnavailable: 1`, the hostname spread and a preferred pod anti-affinity. With two replicas, `minAvailable: 1` lets a drain evict one pod at a time. A `minAvailable` equal to the replica count blocks every drain, so leave room below it. The API budget works with the HPA because it counts the pods that currently match its selector.

Migration uses `helm.sh/hook-delete-policy: before-hook-creation,hook-succeeded`, so completed release Jobs do not accumulate while failed Jobs remain inspectable. Seed uses a `post-install,post-upgrade` hook and refuses to render in production unless both seed flags are explicitly true.

### A worker that runs once

Set `worker.singleInstance: true` when two worker pods must not run at the same time, such as a
scheduler without a lease or the only writer of a volume. The default rollout starts the new pod
first. `maxSurge: 0` does not fix that: Kubernetes starts the new pod as soon as the old one is
told to stop, so both run for up to `worker.terminationGracePeriodSeconds`.

`Recreate` waits until the old pods are gone, but
[only on a rollout](https://kubernetes.io/docs/concepts/workloads/controllers/deployment/#recreate-deployment).
After `kubectl delete pod` or an eviction the replacement starts while the old pod still
terminates, and a pod on a node that lost its network can keep running beside its replacement. The
API server also accepts `kubectl scale`, which no policy checks. A worker whose correctness depends
on running alone therefore also needs a lease or a write that fails for the older pod. The jobs of
`baukit-jobs` have both: a lease per job, and `complete_lease_in_transaction`, which refuses the
write of a worker that lost its lease. See
[Leases and side effects](../../../docs/guide/jobs.md#leases-and-side-effects). A worker that only
runs such jobs does not need this setting.

### Redis

| Value | Default | Description |
|---|---:|---|
| `redis.enabled` | `false` | Create non-persistent Redis for expendable product state. |
| `redis.replicas` | `1` | `1` creates a Deployment; odd values `>= 3` create Redis + Sentinel pods in a StatefulSet. `2` and even values fail rendering. |
| `redis.image.repository` / `tag` / `digest` / `pullPolicy` | `redis` / `8.12.2-alpine` / `sha256:7c001f908c1ff6b7cb87fabf75dce17abea4de0f4a4a1e26d94a43a7c2a4ddb2` / `IfNotPresent` | Redis image settings; the default pins an exact Redis 8 Alpine patch release by digest, and the rendered image is `redis:8.12.2-alpine@<digest>`. |
| `redis.resources.requests.cpu` / `memory` / `ephemeral-storage` | `10m` / `64Mi` / `32Mi` | Redis requests. |
| `redis.resources.limits.memory` / `ephemeral-storage` | `64Mi` / `128Mi` | Redis limits; memory equals the request and there is no CPU limit. |
| `redis.terminationGracePeriodSeconds` / `preStopSleepSeconds` | `30` / `5` | Grace period and the `preStop` sleep while Service endpoints drop; the sleep must stay below the grace. |
| `redis.emptyDirSizeLimit` | `32Mi` | `sizeLimit` of each Redis and Sentinel `emptyDir`. |
| `redis.startupProbe.*` | `2s` period, `2s` timeout, `30` failures | `redis-cli ping` startup probe in front of liveness. |
| `redis.livenessProbe.*` | `5s` initial delay, `10s` period, `2s` timeout, `3` failures | `redis-cli ping` liveness settings. |
| `redis.readinessProbe.*` | `2s` initial delay, `5s` period, `2s` timeout, `3` failures | `redis-cli ping` readiness settings. |
| `flags.enabled` | `false` | Run flagd in the release and set `<PREFIX>__FLAGS__OFREP_URL` on the API and worker to `http://<release>-flagd:<flags.ports.ofrep>`. |
| `flags.config` | an empty flag file | The flagd flag file that `baukit generate flags` writes, rendered into ConfigMap `<release>-flagd`. flagd reloads a changed ConfigMap without a restart. |
| `flags.image.repository` / `tag` / `digest` / `pullPolicy` | `ghcr.io/open-feature/flagd` / `v0.19.0` / `sha256:ff8a3331927805db001af431d27580a404e3dbcdcc1b94426984c46f7564d808` / `IfNotPresent` | flagd image, pinned by digest. |
| `flags.ports.ofrep` / `management` | `8016` / `8014` | OFREP port behind the Service, and the port of the `/healthz` and `/readyz` probes. |
| `flags.resources.requests.cpu` / `memory` / `ephemeral-storage` | `10m` / `64Mi` / `16Mi` | flagd requests; the memory limit equals the request. |
| `flags.replicas` | `1` | flagd pods. Above one, flagd gets the node spread and a PodDisruptionBudget (`flags.podDisruptionBudget`, same fields as `api`). |
| `flags.terminationGracePeriodSeconds` / `preStopSleepSeconds` | `30` / `5` | Grace period and the `preStop` sleep. |

Redis uses a fixed image-specific UID/GID security context (`999:1000`), drops all capabilities, and keeps a read-only root filesystem. Writable data, Sentinel configuration, and `/tmp` paths are `emptyDir` volumes. Both RDB snapshots and append-only files are disabled; there is no persistent storage contract, and a full restart resets all buckets.

### Services, ingress, and scaling

| Value | Default | Description |
|---|---:|---|
| `service.type` / `service.port` | `ClusterIP` / `80` | API-only Service type and port. |
| `service.annotations` | `{}` | Extra annotations on the public API Service. |
| `opsService.type` / `opsService.port` | `ClusterIP` / `9090` | Private API ops Service type and port. |
| `opsService.annotations` | `{}` | Extra API ops Service annotations. |
| `opsService.prometheusScrape.enabled` / `path` | `true` / `/metrics` | Add correctly ported `prometheus.io/*` scrape annotations. |
| `workerOpsService.type` / `workerOpsService.port` | `ClusterIP` / `9090` | Private worker ops Service settings. |
| `workerOpsService.annotations` | `{}` | Extra worker ops Service annotations. |
| `workerOpsService.prometheusScrape.enabled` / `path` | `true` / `/metrics` | Worker annotation-discovery settings. |
| `route.enabled` | `false` | Create the API `HTTPRoute`. With `canary.enabled` Flagger creates it instead. |
| `route.parentRef.name` / `namespace` / `sectionName` | `""` / `traefik` / `api` | Product Gateway and its API listener. An empty name means the Gateway named after the release namespace, which `deploy/platform/components/product-gateway` creates. Each product Gateway has its own entry-point rate and connection budget. |
| `route.rateLimitMiddleware` | `""` | Name of a Traefik `Middleware` in the release namespace that runs on the API and web routes, after the limits of the platform entry point. Rendering fails with `canary.enabled`: Flagger writes that route and cannot attach a Middleware. |
| `route.hosts` | example host/path | Hostnames, each with `paths[].path` and `paths[].pathType` (`Prefix` or `Exact`). One route serves every host, so all hosts list the same paths. |
| `autoscaling.enabled` | `false` | Enable an autoscaling/v2 HPA for the API. |
| `autoscaling.minReplicas` / `maxReplicas` | `2` / `4` | HPA replica range. Two keeps one pod serving through a node drain. |
| `autoscaling.behavior` | scale down after 300 s stable, scale up at most 100% per 60 s | HPA `spec.behavior`, rendered as given. |
| `autoscaling.targetCPUUtilizationPercentage` | `70` | CPU utilization target; set empty to omit. |
| `autoscaling.targetMemoryUtilizationPercentage` | `""` | Optional memory utilization target. |
| `serviceMonitor.enabled` | `false` | Request capability-gated API/worker ServiceMonitors. |
| `serviceMonitor.interval` / `scrapeTimeout` | `30s` / `10s` | ServiceMonitor endpoint timing. |
| `serviceMonitor.labels` | `{}` | Extra labels used by the Prometheus Operator's monitor selector. |
| `backing.postgres.passwordSecretRef.name` | `""` | Secret with the database login in its keys `username` and `password`, such as the copy that `deploy/platform/components/tenant-database` keeps. Every process gets them as the files `<PREFIX>__DATABASE__CREDENTIALS__USERNAME` and `__PASSWORD` plus `<PREFIX>__DATABASE__CREDENTIALS__METHOD=password`, and follows a rotation without a restart. `<PREFIX>__DATABASE__URL` then carries no user and no password. See "Rotated database passwords". |
| `backing.postgres.shared.poolerName` | `""` | PgBouncer Pooler the API may reach in shared mode. Empty means `<clusterName>-pooler-rw`. |
| `backing.postgres.shared.directUrlSecretRef.name` / `key` | `""` / `uri` | Secret holding a URL to `<clusterName>-rw`. When set, the worker, migrate and seed processes read `<PREFIX>__DATABASE__URL` from it and get no egress to the pooler; only the API keeps the pooled URL from `config.existingSecretRefs`. Transaction pooling drops the worker's `statement_timeout` and the pooler's 35 s `query_timeout` cuts longer jobs. Without it the worker's `LISTEN` for enqueue wakeups runs through the pooler, never hears a `NOTIFY`, and the worker falls back to idle polling. With it the worker also gets `<PREFIX>__DATABASE__MAX_CONNECTIONS=5`, so two worker pods fit the tenant database during a rollout. A value in `config.overrides` or `worker.env` wins. The chart cannot see a value in a Secret, in `envFrom` or in a file of the image, and its default replaces that one. |
| `backing.postgres.shared.clientCertificateSecretRef.name` | `""` | Secret with `username`, `tls.crt` and `tls.key`, such as the copy that `deploy/platform/components/tenant-database-certificate` keeps. The worker, migrate and seed processes get `<PREFIX>__DATABASE__CREDENTIALS__METHOD=client_certificate` and the three files instead of the password. See "Client certificate for direct connections". |
| `backing.postgres.shared.migration.urlSecretRef.name` / `key` | `""` / `uri` | Direct URL for the migrate Job only. It carries the migration login, or no user when one of the next two names it. Empty means `directUrlSecretRef`. |
| `backing.postgres.shared.migration.passwordSecretRef.name` | `""` | Secret with `username` and `password` for the migrate Job only, such as `platform-db-<name>-migrate` of `deploy/platform/components/tenant-database`. Needs a direct URL. See "A login of its own for the migrations". |
| `backing.postgres.shared.migration.clientCertificateSecretRef.name` | `""` | Secret with `username`, `tls.crt` and `tls.key` for the migrate Job only, such as `platform-db-<name>-migrate-direct` of `deploy/platform/components/tenant-database-certificate`. Not together with `migration.passwordSecretRef`. |
| `backing.postgres.dedicated.urlSecretRef.name` / `key` | `""` / `uri` | URL for every process except the migrate Job in dedicated mode. `backing.postgres.passwordSecretRef` may name its login. Empty means that every process uses `<clusterName>-app`, whose login owns the database. |
| `backing.postgres.dedicated.migration.*` | `""` | The three values of `backing.postgres.shared.migration` for dedicated mode. Empty means that the Job uses `<clusterName>-app`. The two login Secrets need `dedicated.migration.urlSecretRef` or `dedicated.urlSecretRef`. |
| `canary.enabled` | `false` | Render a Flagger `Canary` for the API Deployment, its three `MetricTemplate`s and no API `HTTPRoute`, which Flagger writes. See "Progressive delivery". |
| `canary.prometheusAddress` | `""` | Prometheus API the `MetricTemplate`s query. Empty means `http://tenant-metrics-proxy.<namespace>.svc.cluster.local:8080`, which tenant namespaces require. |
| `canary.progressDeadlineSeconds` | `600` | Flagger's progress deadline for the canary Deployment. |
| `canary.analysis.interval` / `threshold` / `stepWeight` / `maxWeight` | `1m` / `5` / `10` / `50` | Flagger analysis schedule; `threshold` failed checks roll back. |
| `canary.metrics.interval` / `maxBurnRate` / `maxErrorPercent` / `maxP95Seconds` | `1m` / `14.4` / `1` / `0.5` | `rate()` window and the gates on the canary's error budget burn, 5xx percentage and p95 latency. The burn rate divides the 5xx share by the budget of `slo.availability.objective`. |
| `canary.traffic.enabled` | `false` | Run a Flagger loadtester that sends requests to the canary pods. See "Traffic for the analysis". |
| `canary.traffic.path` | `/.well-known/security.txt` | GET path on the API port. It must answer 2xx without a login. |
| `canary.traffic.requestsPerSecond` | `1` | Requests per second during each check, 1 to 10. |
| `canary.traffic.image` | `ghcr.io/fluxcd/flagger-loadtester` `0.39.0` by digest | Loadtester image. |
| `canary.traffic.resources` | 10m CPU, 64Mi memory | Loadtester resources. |

### NetworkPolicy

| Value | Default | Description |
|---|---:|---|
| `networkPolicy.enabled` | `true` | Create default-deny and explicit allow policies. |
| `networkPolicy.ingressController.namespaceSelector` | `traefik` | Namespace selector for the ingress controller. |
| `networkPolicy.ingressController.podSelector` | `app.kubernetes.io/name=traefik`, `app.kubernetes.io/instance=traefik-traefik` | Traefik pod selector allowed to the API and web ports. |
| `networkPolicy.prometheus.namespaceSelector` | `observability` | Namespace selector for metrics scrapers. |
| `networkPolicy.prometheus.podSelector` | `app.kubernetes.io/name=prometheus` | Scraper pod selector allowed to ops ports. |
| `networkPolicy.flagger.namespaceSelector` | `flagger-system` | Namespace of the Flagger pods, the only ones the `canary.traffic` loadtester admits. |
| `networkPolicy.flagger.podSelector` | `app.kubernetes.io/name=flagger` | Flagger pod selector. |
| `networkPolicy.dns.namespaceSelector` | `kube-system` | Namespace selector for DNS. |
| `networkPolicy.dns.podSelector` | `k8s-app=kube-dns` | CoreDNS pod selector. |
| `networkPolicy.dns.k3sCompatible` | `false` | Add a destination-independent TCP/UDP port-53 rule for k3s Service-IP policy enforcement. |
| `networkPolicy.additionalIngress` | `[]` | Raw NetworkPolicy ingress-rule list admitted to every process. |
| `networkPolicy.additionalEgress` | `[]` | Raw NetworkPolicy egress-rule list appended after TCP/UDP DNS. The migrate Job of the first install starts before these rules exist, so list what it needs under `migration.networkPolicy.additionalEgress`. |

## Service level objectives

`slo.enabled=true` renders a PrometheusRule with the product's own objectives for the API. It needs the PrometheusRule CRD and `slo.runbookBaseUrl`. Without it the chart renders no rule, and the generic alerts of the `baukit-observability` pack stay the only ones.

`slo.availability.objective` is the share of requests that must not answer 5xx. `slo.latency.objective` is the share that must finish within `slo.latency.target` seconds. The target has to be an `le` bound of `http_request_duration_seconds` as the service exports it, such as `"0.25"`. Each entry of `slo.routeClasses` adds a class with a `name`, a `routes` regex on the `route` label and its own `availability` or `latency`; a class without one takes the defaults. The `default` class covers every route.

For each class the rule records `baukit:http_requests_5xx:slo_burn_rate<window>` and `baukit:http_request_latency:slo_burn_rate<window>` over 5m, 30m, 1h and 6h with an `slo_class` label. `BaukitSloAvailabilityBurnFast` and `BaukitSloLatencyBurnFast` page when the 5m and 1h windows both burn more than 14.4 times the budget. The `Slow` alerts warn on 30m and 6h above 6 times. Every alert needs 100 requests of the class in its long window, 5 of them failed or slow, and links the `slo-burn` runbook.

```yaml
slo:
  enabled: true
  runbookBaseUrl: https://example.com/runbooks
  availability: {objective: 0.999}
  latency: {target: "0.5", objective: 0.99}
  routeClasses:
    - name: checkout
      routes: "/checkout.*"
      availability: {objective: 0.9999}
```

## Progressive delivery

The API and worker Deployments select on `baukit.dev/workload: <fullname>-<process>`, the label the
platform's Flagger base selects on. With `canary.enabled=true`, Flagger copies the API Deployment to
`<fullname>-api-primary`, rewrites that label to `<fullname>-api-primary` there, scales the chart's
Deployment to zero, and runs each new pod template as the canary. Flagger writes the `HTTPRoute`
`<fullname>-api` from the Canary's `gatewayRefs`, `hosts` and `match`, which the chart fills from
`route` and the MCP paths, so the chart renders no API route.

On a running release this replaces the live route. Read "Turn the canary on for a running release" and
"Patches on the API route" first.

If the first revision never gets ready, the Canary stays in `Initializing`. Flagger copied that
revision's pod template to the primary and does not update the primary before the Canary is
`Initialized`, so a fixed release does not reach it. Run
`kubectl -n <namespace> delete canary <fullname>-api`, which also removes the primary, and then release
the fix. The Helm upgrade creates the Canary again.

The API ServiceMonitor sets `rollout="primary"` on series from pods whose workload label ends in
`-primary` and `rollout="canary"` on the others. The three `MetricTemplate`s filter on
`rollout="canary"`, so the gates see only the canary: the error budget burn against
`slo.availability.objective`, the 5xx share of `http_requests_total` and the p95
of `http_request_duration_seconds`. Flagger checks the burn rate first, so a failing canary halts on it. A canary that
answered requests and no 5xx has an error share of 0. One that answered no request has no error share,
and a gate with no data counts as a failed check, so the canary needs
traffic during the analysis. Set `serviceMonitor.enabled=true` with the canary. The worker is not
promoted. With a canary or an HPA the API Deployment has no `replicas` field, so a Helm upgrade never
scales the idle canary Deployment back up. Flagger 1.45 creates the primary with the target's
replica count, 1 when the field is absent, and runs the canary at the primary's count
(`pkg/canary/deployment_controller.go`). Without `autoscaling.enabled` the primary therefore runs
one pod and `api.replicas` has no effect; enable autoscaling to run more, and Flagger copies the
HPA to `<fullname>-api-primary`.

### Turn the canary on for a running release

Helm deletes the chart's route `<fullname>` in the upgrade that sets `canary.enabled`, and Flagger
writes `<fullname>-api` only after the primary is ready. Without the copy below the API answers 404 in
between. The chart cannot keep its route for that time. A template sees the live Canary only through
Helm's `lookup`, which finds nothing in `helm template` and GitOps diffs. A route that stays in the
release also loses its pods when Flagger scales the chart's Deployment to zero.

Flagger takes over an existing HTTPRoute that has the name it would use. So give the route a copy under
that name before the upgrade. It leads to the same Service and serves until Flagger points it to the
primary.

1. Copy the route:

   ```sh
   kubectl -n <namespace> get httproute <fullname> -o json |
     jq '{apiVersion, kind, metadata: {name: "<fullname>-api", namespace: .metadata.namespace}, spec}' |
     kubectl create -f -
   ```

2. Release `canary.enabled: true`.
3. Wait until the Canary exists and is `Initialized`. Under Flux the release lands later than the
   commit, and `kubectl wait` fails at once on an object that does not exist yet:

   ```sh
   kubectl -n <namespace> wait canary/<fullname>-api --for=create --timeout=15m
   kubectl -n <namespace> wait canary/<fullname>-api --for=jsonpath='{.status.phase}'=Initialized --timeout=15m
   ```

Flagger sets no owner on a route it did not create. When you turn the canary off or delete the Canary for
good, run `kubectl -n <namespace> delete httproute <fullname>-api` too, or the old route keeps sending
requests to Services that are gone.

### Patches on the API route

A kustomize patch on the HTTPRoute `<fullname>` matches nothing once the canary is on. The chart renders
no such object any more, Flagger writes `<fullname>-api` from the Canary, and it resets edits to that
route. The paths a patch added then answer 404. List them in `route.hosts[].paths` before you turn the
canary on, and delete the patch. `check-deploy-values` fails on a patch whose target matches nothing.

### Traffic for the analysis

A service with little traffic of its own sets `canary.traffic.enabled=true`. The chart then runs one
Flagger loadtester pod, `<fullname>-loadtester`, and adds two webhooks to the Canary. `pre-rollout`
sends requests before the first user request reaches the canary, and `rollout` sends them again in each
check. Both send `GET canary.traffic.path` to `<fullname>-api-canary` for one `canary.metrics.interval`
and answer when that time is over, so the metric checks that follow read a full window. One check
therefore takes `canary.metrics.interval` or `canary.analysis.interval`, whichever is longer.

`pre-rollout` passes only when the canary answers every request with a 2xx. Any other status and a
refused or timed-out connection fail the check, and users get no request to the canary before it
passes. Flagger repeats it and rolls back after `canary.analysis.threshold` failed checks.

`rollout` never decides about the release. It succeeds also when the canary answers 5xx or refuses the
connection, and the error gates then fail on the 5xx or on the missing data. The synthetic requests
count in the error share next to those of users, so a high `requestsPerSecond` hides the 5xx that only
user requests hit. At the default of one request a second, one 5xx in a window of one minute is above
`canary.metrics.maxErrorPercent`. Turn the option off once the service has steady traffic.

The path has to answer 2xx on the API without a login, and the API's rate limit has to admit
`requestsPerSecond` from one address: a 404 or a 429 fails `pre-rollout`. The default is the
security.txt that a generated backend serves.

The loadtester runs commands it receives over HTTP. Its NetworkPolicy admits only the Flagger pods of
`networkPolicy.flagger` and lets it reach only DNS and the canary API pods, also with
`networkPolicy.enabled=false`. It refuses calls for a Canary in another namespace, and it has no
service account token. `podLabels`, `networkPolicy.additionalIngress` and
`networkPolicy.additionalEgress` do not apply to it. The platform's Flagger NetworkPolicy opens the
way to it in tenant namespaces; elsewhere Flagger needs an egress rule to pods with
`app.kubernetes.io/name: loadtester` on port 8080.

On the baukit platform the OTel Collector tags each span with the sending pod's workload label as the
resource attribute `baukit.workload`, so Tempo tells the tracks apart the same way:
`<fullname>-api-primary` on the primary, `<fullname>-api` on the canary.

## Web app

`web.enabled` adds a Deployment, Service, optional `HTTPRoute` and NetworkPolicy for the product web
image, which `baukit generate dockerfile` writes as `web/Dockerfile`. The image carries its own nginx
config: it serves the build, `/healthz` and `/runtime-config.json`, and sends the CSP,
`Cross-Origin-Opener-Policy: same-origin`, `Cross-Origin-Resource-Policy: same-origin`,
`X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer` on every response. The chart
mounts no nginx config.

The same image runs in every environment, so nothing environment-specific is in it. Each entry of
`web.runtime` becomes the env var `BAUKIT_WEB_<NAME>`. At start the image validates the values,
writes `/runtime-config.json` and adds their origins to the CSP. A missing or invalid value makes
the container exit at start, so a rollout with a bad value never turns ready.

The chart also passes `deploymentEnvironment` as `BAUKIT_WEB_ENVIRONMENT`. The Clerk and WorkOS images
refuse `LOCAL_OIDC_ISSUER`, which signs in against a Keycloak realm, unless it is `local` or `testing`.
Rendering fails when `web.runtime` sets `ENVIRONMENT`.

```sh
helm upgrade --install app deploy/chart/baukit-app --set web.enabled=true \
  --set-string web.runtime.API_URL=https://api.example.com \
  --set-string web.runtime.OIDC_ISSUER=https://identity.example.com/realms/app
```

`--set-string web.runtime.POPUP_SIGN_IN=true` is for an app that signs in through a popup on another
origin. Pages then send `Cross-Origin-Opener-Policy: same-origin-allow-popups`, and the sign-in
callback sends none. The frontend guide says what that gives up.

`web.runtime.API_URL` is required, and rendering fails without it. The schema accepts names
matching `^[A-Z][A-Z0-9_]*$` and non-empty string values. The names the template web app reads are
`API_URL`, `OIDC_ISSUER`, `LOCAL_OIDC_ISSUER`, `POSTHOG_HOST`, `MEDIA_ORIGIN`, `SUITE_HUB_API_URL`,
`POPUP_SIGN_IN`, `CLERK_PUBLISHABLE_KEY`, `IMPRINT_URL`, `PRIVACY_POLICY_URL`, `TERMS_URL` and
`ACCESSIBILITY_URL`; a product adds its own the same way.

The root filesystem is read-only. The pod gets two `emptyDir` volumes, `/tmp` (`tmpVolume.sizeLimit`)
for everything the image renders at start and `/var/cache/nginx` (`web.cacheSizeLimit`).
`web.route` uses the Gateway of `route.parentRef`, its listener `web.route.sectionName` (default `web`), and `route.rateLimitMiddleware`. Serve web and API
on one registrable domain (ADR 0006 section 8).

| Value | Default | Description |
|---|---:|---|
| `web.terminationGracePeriodSeconds` | `30` | nginx pod grace period. |
| `web.preStopSleepSeconds` | `5` | `preStop` sleep that keeps nginx serving while endpoints drop. Must be lower than the grace period. |
| `web.startupProbe.enabled` / `periodSeconds` / `timeoutSeconds` / `failureThreshold` | `true` / `2` / `2` / `15` | `/healthz` startup probe. Turning it off needs `web.livenessProbe.enabled=false`. |
| `web.livenessProbe.*` / `web.readinessProbe.*` | `10s` / `5s` period, `2s` timeout, `3` failures | TCP liveness on the http port, so only an nginx that stops accepting connections is restarted; `/healthz` readiness. |
| `web.runtime` | `{}` | Map of `NAME` to value, passed as `BAUKIT_WEB_<NAME>`. `API_URL` is required. |
| `web.cacheSizeLimit` | `64Mi` | `sizeLimit` of the nginx cache `emptyDir`. |
| `web.resources` | `10m` CPU, `64Mi` memory, `32Mi`/`128Mi` ephemeral storage | Memory limit equals the request; no CPU limit. |
| `web.podDisruptionBudget.minAvailable` / `maxUnavailable` | `""` / `""` | The web gets a budget when `web.replicas > 1`. Set at most one field, as for the API budget. |

## Workload rules

Every render meets the workload rules the Kyverno security and reliability policies check:

- Each container has a read-only root filesystem, repeats `runAsNonRoot` and the seccomp profile
  from the pod, drops all capabilities, listens on ports from 1024 up, requests and limits
  `ephemeral-storage`, sets the memory limit equal to the request and has no CPU limit.
- Each `emptyDir` has a `sizeLimit`.
- A container with a liveness probe has a startup probe, and liveness differs from readiness.
- Pods behind a Service sleep in `preStop`, and the grace period covers that sleep plus the drain
  deadline the chart passes as `<PREFIX>__SHUTDOWN__DRAIN_TIMEOUT` (35 s for the API, 40 s for
  the worker by default) plus the shutdown slack after it.
- Deployments and StatefulSets keep at most 5 revisions and never roll every pod at once, except a
  worker with `worker.singleInstance`. Jobs set `backoffLimit` and `ttlSecondsAfterFinished`.
- One replica is always allowed. A replicated process (more than one replica, or the API HPA with
  `maxReplicas > 1`) always gets a budget and a hostname spread, and an HPA-targeted Deployment
  leaves `replicas` unset.

The default `config.secretDelivery: files` keeps secrets out of the process environment. `env`
breaks that rule as soon as a value names a Secret.

`ci/` holds the values profiles the policy checks render: `replicas-1`, `replicas-3`, `single-instance`, `hpa` and
`all-options`. `scripts/test_chart_policy_profiles.py` checks the rules above against the default
values and every profile.

## Local validation

```sh
helm lint --strict . -f tests/images-values.yaml
helm template default . -f tests/images-values.yaml
helm template example . -f ../examples/minimal-api-values.yaml
helm template all-options . -f tests/all-options-values.yaml
for profile in ci/*.yaml; do helm template ci . -f "$profile" >/dev/null; done
python3 -m unittest discover -s ../../../scripts -p 'test_chart_*.py'
```

## Remote MCP

Set `mcp.enabled`, `mcp.resourceUrl`, `mcp.issuer`, and `mcp.allowedHosts` for a
backend generated with `--mcp --backend --auth oidc`. The chart passes these values
as product configuration and adds `/mcp` and the RFC 9728 metadata paths to
the API route on every host. `mcp.allowedOrigins` is an exact list and defaults to empty.
Set `mcp.jwksUri` to fetch signing keys through an internal endpoint, such as
`http://identity-proxy.platform.svc.cluster.local/jwks`. The public
issuer and discovery metadata still use `mcp.issuer`. An empty `mcp.jwksUri`
leaves key discovery to the provider.

Bind the issuer's MCP audience to the same resource URL. The endpoint
shares the API HTTP listener. Use TLS on the ingress and shared Redis for
rate limiting across replicas.

## Platform receiver secret

`platform.receiverSecretRef.name` optionally names a pre-existing receiver Secret, which the API
gets as `<PREFIX>__PLATFORM__RECEIVER_SECRET`. `key` defaults to `receiver-secret`. Set
`previousKey` to a second key, which becomes `<PREFIX>__PLATFORM__PREVIOUS_RECEIVER_SECRET`, and
keep that key in the Secret at all times. Outside a rotation both keys hold the same value, so the
process can pick up a later rotation without a restart. With `secretDelivery: files` the worker,
migration and seed processes get both files too. Keep secret values in the deployment's secret manager.
See [platform adoption](../../../docs/platform/platform-receiver.md) for hub settings.
