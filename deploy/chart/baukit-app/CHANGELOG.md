# Changelog

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

### Fixed

- The policies that Helm creates before the migrate Job now allow DNS. They select the Job's pods and so blocked every other egress, and the DNS rule of the release does not exist at a first install, so the Job could not resolve its database there.

## [0.53.0] - 2026-12-29

## [0.52.0] - 2026-12-25

### Added

- `backing.postgres.shared.migration` gives the migrate Job a database login of its own, with `urlSecretRef`, `passwordSecretRef` or `clientCertificateSecretRef`, so the login of the other processes needs no right to change tables. `backing.postgres.dedicated.migration` does the same for a dedicated cluster, and `backing.postgres.dedicated.urlSecretRef` names the URL of the app login there. With empty values the release renders as before.

### Fixed

- The egress policies of the migrate Job are hooks that Helm creates before the Job. Until now the first install, and the first release after one with `migration.enabled: false`, ran the Job without a way to PostgreSQL.

## [0.51.4] - 2026-12-23

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

- The README waits for the Canary to exist before it waits for `Initialized` when a running release turns `canary.enabled` on. Under Flux the first `kubectl wait` failed at once on the missing Canary.

## [0.48.0] - 2026-12-14

- The README shows how to turn `canary.enabled` on for a running release without the 404 gap, and says that a patch on the chart's HTTPRoute matches nothing after that.
- `api`, `worker`, `migration`, `maintenance` and `seed` have their own `existingSecretRefs`, for a Secret that only that process may read. `config.existingSecretRefs` still goes to all of them.

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

## [0.46.0] - 2026-12-14

- `maintenance.enabled` runs `/app/purge` of the API image as a daily CronJob, for a release without a worker. Runs never overlap, and a run whose purge fails ends in a failed Job. Off by default.

## [0.45.0] - 2026-12-13

- Breaking: in `shared` mode with `backing.postgres.shared.directUrlSecretRef`, the worker gets `<PREFIX>__DATABASE__MAX_CONNECTIONS=5`, where it had the 10 of `baukit-config`. A product that sets its own pool in `config.overrides` or `worker.env` keeps it. Set `WORKER__CONCURRENCY` to at most 4 with the new pool. `deploy/platform/lint/connection_budget.py` tells you when a release needs more connections than its database admits.
- `worker.singleInstance: true` is for a worker that must not run beside itself. It rolls the worker out with `Recreate` and annotates the Deployment `baukit.dev/single-instance: "true"`, which the platform policies of the same release admit. More than one replica fails the render. Off by default. The README says what `Recreate` does not guarantee.
- Breaking: the `pre-rollout` webhook of `canary.traffic` fails unless the canary answers every request with a 2xx. It passed whatever the canary answered, because `hey` exits 0, so a ready API that answered only 503 still got the first traffic step. `canary.traffic.path` must answer 2xx without a login; a 404 now stops the rollout.
- Breaking: `dataKeys.rootKeySecretRef` replaces `browserSession.credentialKeysSecretRef`, and the schema refuses the old key. The API and the worker get `<APP>__DATA_KEYS__ROOT_KEY`, and with `previousKey` also `<APP>__DATA_KEYS__PREVIOUS_ROOT_KEY`. See `docs/migrations/managed-data-keys.md`.
- `backing.postgres.passwordSecretRef.name` reads the database login from a Secret with the keys `username` and `password` instead of the URL, as files that a process follows through a rotation. While a key is missing, the pod stays in `ContainerCreating` and its event names the Secret. Unset by default.
- `backing.postgres.shared.clientCertificateSecretRef.name` gives the worker, migrate and seed processes a login with a client certificate from a Secret with the keys `username`, `tls.crt` and `tls.key`. It needs `backing.postgres.shared.directUrlSecretRef` and `config.secretDelivery: files`. The API goes through the pooler and keeps its password. Unset by default.
- The secrets volume has one source per Secret instead of one per key. The kubelet reads each source on its own, so a pod could get one key from before a change of the Secret and another from after it, such as a new `username` with the old `password`.
- Breaking: `config.secretDelivery` defaults to `files`. A release that relies on the old default `env` sets it, or moves to files first. The README says who still needs `env`, and `docs/migrations/secrets-reload.md` has the steps.
- `serviceAccount.projectedToken` mounts a ServiceAccount token with its own audience and a lifetime of 600 to 3600 s into the API and the worker. It works while `automountToken` is `false`. Off by default.
- `web.runtime.POPUP_SIGN_IN: "true"` makes the web image keep the opener of a sign-in popup on another origin. Unset, every response keeps `Cross-Origin-Opener-Policy: same-origin`. The chart passes it like every other runtime value.
- The chart default for `redis.image` is Redis 8.12.2. It fixes a Sentinel flaw that let a hello message write lines into `sentinel.conf`, and ACL commands that ran as `default` after their user was deleted.
- `config.existingSecretRefs[].items` maps keys of a Secret to file names, so `tls.crt`, `tls.key` and `ca.crt` of a cert-manager Secret become settings without `postRenderers`. It needs `config.secretDelivery: files`.

## [0.44.0] - 2026-12-12

- The canary's `error-percent` and `error-budget-burn` gates return 0 for a canary that answered requests and never a 5xx. The query read nothing, because Prometheus has no 5xx series before the first 5xx, and Flagger rolled back every release of a healthy service. A canary without any request still has no value and fails the check. A copy of the query in a product's own `MetricTemplate` needs the same change.
- `canary.traffic.enabled` runs a Flagger loadtester 0.39.0, pinned by digest, that sends requests to the canary pods before the first step and in each check, so a service without traffic of its own can promote. Its NetworkPolicy admits only the Flagger pods of `networkPolicy.flagger`. It needs the Flagger NetworkPolicy of the same platform release. Off by default.

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- `canary.analysis.stepWeights` lists the traffic steps of a canary, such as `[1, 5, 10, 25, 50]`, in place of `stepWeight` and `maxWeight`. Empty keeps the linear steps.
- `flags.enabled` runs flagd v0.19.0, pinned by digest, with a ConfigMap from `flags.config`, a Service on the OFREP port and NetworkPolicies that admit only the API and worker. Both get `<PREFIX>__FLAGS__OFREP_URL`. `flags.replicas` above one adds the node spread and a PodDisruptionBudget (`flags.podDisruptionBudget`).
- `canary.enabled` adds an `error-budget-burn` gate that divides the canary's 5xx share by the budget of `slo.availability.objective` and fails above `canary.metrics.maxBurnRate`, default 14.4.
- `slo.enabled` renders a PrometheusRule with per-product availability and latency objectives, optional per route class, and multiwindow burn-rate alerts. A release without `slo` renders what it rendered before.

## [0.42.0] - 2026-12-11

- `config.tracesSampler` and `config.tracesSamplerArg` set `OTEL_TRACES_SAMPLER` and `OTEL_TRACES_SAMPLER_ARG`.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

- Values with an `ingress` block fail with a message that points at "Move from ingress to HTTPRoutes" in `docs/guide/upgrading.md`, instead of the schema's "additional properties 'ingress' not allowed".

## [0.40.0] - 2026-12-06

- Breaking: routes attach to the product Gateway. `route.parentRef.name` defaults to empty, which means the Gateway named after the release namespace, and `route.parentRef.sectionName` to `api`. The web route uses the new `web.route.sectionName`, default `web`. A release on the `platform` Gateway sets `route.parentRef` and `web.route.sectionName` explicitly.
- Breaking: the API and web Ingress are Gateway API `HTTPRoute`s on the product Gateway. `route.*` replaces `ingress.*` and `web.route` replaces `web.ingress`; the schema refuses the old keys. `className`, `annotations`, `certManager`, `retry` and `tls` are gone: the Gateway listener holds the certificate and the platform entry point retries. `paths` is required on API hosts, every API host lists the same paths, and `pathType` is `Prefix` or `Exact`.
- Breaking: `route.rateLimitMiddleware` takes the plain name of a Middleware in the release namespace, not `...@kubernetescrd`.
- Breaking: `canary.enabled` uses Flagger's `gatewayapi:v1` provider, so Flagger writes the API `HTTPRoute`. It needs `route.enabled` and refuses `route.rateLimitMiddleware`, because Flagger cannot attach a Middleware. A canary release keeps only the platform's rate limit. Enabling it on a running release interrupts the API until the primary is ready.

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

- The README says that `ingress.rateLimitMiddleware` takes the plain Middleware name with `canary.enabled`, not `...@kubernetescrd`.
- `config.secretDelivery: files` mounts the app's Secrets in one read-only volume and sets `<PREFIX>_SECRETS_DIR`, so a render passes `disallow-secrets-in-env`. The default `env` renders the same variables as before. The README section "Runtime contract" lists what to check before switching a running product.
- The web container gets `BAUKIT_WEB_ENVIRONMENT` from `deploymentEnvironment`. Rendering fails when `web.runtime` sets `ENVIRONMENT`, so remove that key if a product uses it.

## [0.37.0] - 2026-12-03

- Breaking: the web image carries its own nginx config, so the chart no longer renders the `<fullname>-web` ConfigMap, no longer mounts `default.conf` and no longer takes `web.contentSecurityPolicy`. The schema refuses that key. New `web.runtime` maps a `NAME` to a value and becomes the env var `BAUKIT_WEB_<NAME>` on the web container; the image validates it at start and serves it as `/runtime-config.json`. `web.runtime.API_URL` is required when `web.enabled`. Upgrade: rebuild the web image from the `web/Dockerfile` that `baukit generate dockerfile` writes, drop `--set-file web.contentSecurityPolicy=...`, and set `web.runtime.API_URL` (plus `OIDC_ISSUER` and the other origins the app uses) per environment. `/tmp` and `/var/cache/nginx` stay the only writable paths.
- The web liveness probe is a TCP check on the http port instead of `GET /healthz`, which readiness keeps. Before, the two probes differed only in their period, which passed `require-startup-probe` without giving liveness its own check.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- A process with `replicas: 0` renders with any `strategy.maxUnavailable`; the guard that refuses one taking every pod down only applies when the process has pods.
- Breaking: `priorityClassName` defaults to `tenant-standard` and `allowedPriorityClasses` to `[tenant-standard]`. The platform's `cluster-baseline` creates the class, and `require-priorityclass-production` denies a production tenant pod without it. A cluster without the class rejects the pods; set `priorityClassName: ""` there.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

- Breaking: `topologySpread.enabled`, `topologySpread.topologyKey` and `*.podDisruptionBudget.enabled` are gone. A replicated process (more than one replica, or the API HPA with `maxReplicas > 1`) always gets a PodDisruptionBudget and a `kubernetes.io/hostname` spread; one replica gets neither. Budgets set `unhealthyPodEvictionPolicy: AlwaysAllow`, and a `minAvailable` at or above the replica count or a `maxUnavailable` of zero fails rendering.
- Breaking: CPU limits are gone, memory limits equal memory requests (API, worker, Jobs 128Mi; web and Redis 64Mi), and every container requests and limits `ephemeral-storage`. The schema rejects `limits.cpu` and requires memory and `ephemeral-storage` in both maps.
- Every `emptyDir` has a `sizeLimit` (`tmpVolume.sizeLimit`, `web.cacheSizeLimit`, `redis.emptyDirSizeLimit`); an `emptyDir` in `*.volumes` without one fails rendering.
- Containers repeat `runAsNonRoot` and `seccompProfile` from the pod. Container ports below 1024 fail the schema.
- The worker sleeps 5 s in `preStop` when its ops Service runs (`worker.preStopSleepSeconds`), so its default drain drops from 45 s to 40 s. Redis gets a startup probe, a `preStop` sleep and `redis.terminationGracePeriodSeconds`. Web liveness and readiness probes get their own timings and differ.
- A startup probe can only be turned off together with the liveness probe.
- Deployments and the Redis StatefulSet keep `revisionHistoryLimit: 3` (at most 5). Worker, web and single Redis use a RollingUpdate with `maxUnavailable: 0`; single Redis no longer uses `Recreate`. A `maxUnavailable` that takes every pod down fails rendering.
- `priorityClassName` sets a priority class on every pod, checked against `allowedPriorityClasses`.
- Sentinel Redis gets a preferred pod anti-affinity on `kubernetes.io/hostname`.
- `ci/` holds the `replicas-1`, `replicas-3`, `hpa` and `all-options` values profiles.

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

- The API Deployment renders no `replicas` with `canary.enabled`, as it already did with `autoscaling.enabled`. A Helm upgrade used to scale the canary target back to `api.replicas` next to Flagger's primary.
- Shared Postgres: `backing.postgres.shared.directUrlSecretRef` points the worker, migrate and seed processes at a direct `<clusterName>-rw` URL, and backing egress admits the API, and the other processes without that Secret, to the `<clusterName>-pooler-rw` pods (`backing.postgres.shared.poolerName`). Before, the chart allowed only the cluster pods, so an API URL to the pooler was blocked.
- Breaking: the API and worker Deployment selectors and pod labels gain `baukit.dev/workload: <fullname>-<process>`, the label Flagger selects on and rewrites to `<fullname>-<process>-primary`. A selector is immutable, so delete both Deployments before upgrading. Services, PDBs and topology spread leave the label out, so they cover the `-primary` pods too.
- `canary.enabled` hands the API Deployment to Flagger: a `Canary` with the Traefik provider, two `MetricTemplate`s copied from the platform's `baukit-http-error-percent` and `baukit-http-p95-seconds` (gates at 1% 5xx and 0.5 s p95), an `IngressRoute` to Flagger's `TraefikService` in place of the Ingress, and API ServiceMonitor relabelings that set `rollout="primary"` or `rollout="canary"` from the pod's workload label. The templates query the release namespace's `tenant-metrics-proxy` unless `canary.prometheusAddress` is set. cert-manager annotations do not apply to an IngressRoute, so `ingress.certManager.clusterIssuer` is refused with a canary.
- The API grace period defaults to 45 s and the drain is the grace minus the preStop sleep minus 5 s (35 s), above the 30 s request timeout. Rendering fails when nothing is left for the drain.
- The worker grace period defaults to 60 s and the worker drains for the grace minus 15 s, so it no longer runs into SIGKILL.
- API and worker readiness probes time out after 4 s instead of 2 s, above the 2 s readiness check.
- The web Deployment gets a preStop sleep, a startup probe, a configurable grace period and a PodDisruptionBudget above one replica.
- The HPA defaults to `minReplicas: 2` and renders `autoscaling.behavior` (scale-down stabilization 300 s, scale-up at most 100% per 60 s).
- The API Ingress gets a Traefik retry Middleware (`ingress.retry`, 2 attempts, 100ms initial interval) for connection errors. The web Ingress does not retry.

## [0.31.0] - 2026-11-26

- `opsService.type` accepts only `ClusterIP`. The ops port serves metrics and admin endpoints and must not leave the cluster; values with `NodePort` or `LoadBalancer` now fail schema validation.
- `config.overrides` sets `RATE_LIMIT__TRUSTED_PROXY_HOPS` to `1` because the library default is now `0`. The chart assumes one Traefik hop in front of the API; override it if your ingress path differs.

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

- With `redis.replicas` of 3 or more, each Sentinel marks a dead master down after its own delay (5 s in pod 0, then 2 s more per ordinal) and the failover timeout drops from 30 s to 10 s. Sentinels that lost the master together reached odown together, each voted for itself, and the retry 60 s later could split again, the same race as platform redis-ha (CI run 45368520390). Updating restarts the Redis pods once.

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

## [0.29.0] - 2026-11-23

- A worker can opt in to the backing Redis with the new `worker.redis.enabled`, default `false`. With it on, `backing.redis.mode` set and the worker enabled, the worker receives `<PREFIX>__RATE_LIMIT__REDIS_KEY_NAMESPACE`, in `dedicated` mode `<PREFIX>__RATE_LIMIT__REDIS_URL`, a `<redis>-worker-egress` NetworkPolicy and admission in `<redis>-ingress`, and in `shared` mode the `baukit.dev/redis-client` label and the `platform-redis` rule in its backing egress. `config.existingSecretRefs` already reached the worker. With the default, a release renders as before. A product that turns it on and also set the worker's Redis URL in `worker.env` must drop that entry, or the container lists the variable twice and server-side apply rejects it.

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

- New `backing.postgres.mode` and `backing.redis.mode` (`shared` or `dedicated`, empty by default). `shared` adds the platform client label and egress; `dedicated` Postgres reads `<PREFIX>__DATABASE__URL` from the CNPG Secret `<cluster>-app` and allows egress to that cluster's pods; `dedicated` Redis turns on the chart's Redis and sets `<PREFIX>__RATE_LIMIT__REDIS_URL`. With either Redis mode the API gets `<PREFIX>__RATE_LIMIT__REDIS_KEY_NAMESPACE`, `<product>-<deploymentEnvironment>:` unless `backing.redis.keyNamespace` or an override sets it. The backing egress goes into a separate `<release>-<process>-backing-egress` NetworkPolicy. With empty modes the output is unchanged.

## [0.28.6] - 2026-11-22

## [0.28.5] - 2026-11-22

## [0.28.4] - 2026-11-19

- `baukit-app.image` renders `repository:tag@digest` when an image sets both `tag` and `digest`. It rendered `repository@digest` and dropped the tag, unlike the platform's own pins. The runtime still pulls by the digest. Without a tag the reference stays `repository@digest`, and without a digest `repository:tag`.

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

- The default Redis image is `8.10.3-alpine`, and `redis.image.digest` pins it by digest, so the rendered image is `redis@sha256:7958cfbb9d152f87dadfbc89f1b0b15938f0b81ff8982feb327476f4911935c3`.

## [0.28.0] - 2026-11-17

## [0.27.4] - 2026-11-17

## [0.27.3] - 2026-11-17

## [0.27.2] - 2026-11-17

## [0.27.1] - 2026-11-17

## [0.27.0] - 2026-11-17

## [0.26.7] - 2026-11-17

## [0.26.6] - 2026-11-17

## [0.26.5] - 2026-11-17

## [0.26.4] - 2026-11-16

- Breaking: the API and worker ServiceMonitors set `honorLabels: false`. Application labels that clash with target labels arrive as `exported_<name>`, so `fixed_window_amount_budget_decisions_total` carries the budget namespace in `exported_namespace`. Tenant namespaces on the baukit platform refuse `honorLabels: true`.

## [0.26.3] - 2026-11-16

## [0.26.2] - 2026-11-16

## [0.26.1] - 2026-11-16

## [0.26.0] - 2026-11-16

- Breaking: images have no default tag. Each image needs `image.tag` or `image.digest`, and `latest` fails the schema and the render. A digest renders `repository@sha256:...`.
- Breaking: `values.schema.json` rejects unknown keys and wrong types.
- Breaking: the default ingress-controller peer is the Traefik base (namespace `traefik`, `app.kubernetes.io/instance: traefik-traefik`) instead of `kube-system`.
- Breaking: PodDisruptionBudgets are on by default and render when a process runs more than one replica or the API autoscales. Without `minAvailable` or `maxUnavailable` they use `maxUnavailable: 1`.
- Breaking: the chart needs Kubernetes 1.30 for the native `preStop` sleep. The API sleeps `api.preStopSleepSeconds` (5) before SIGTERM, and `SHUTDOWN__DRAIN_TIMEOUT` is the grace period minus that sleep.
- Add a release ServiceAccount with `automountServiceAccountToken: false`, used by every pod.
- Add startup probes for the API and worker, a soft hostname topology spread for API, worker and web, `ttlSecondsAfterFinished` on the migration and seed Jobs, and an `emptyDir` `/tmp` mount for every application process.
- The render fails when `<process>.volumes` names a volume `tmp` or `<process>.volumeMounts` mounts `tmp` or `/tmp`, since the chart already provides that mount. Drop those entries from your values.

## [0.25.2] - 2026-11-13

## [0.25.1] - 2026-11-13

## [0.25.0] - 2026-11-13

## [0.24.0] - 2026-11-12

## [0.23.0] - 2026-11-12

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

- Add optional API and worker PodDisruptionBudgets through `api.podDisruptionBudget` and `worker.podDisruptionBudget`, off by default. Each takes exactly one of `minAvailable` or `maxUnavailable`.

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

- Add optional API-only existing Secret references for current and previous platform receiver secrets.

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

## [0.10.19] - 2026-10-11

## [0.10.18] - 2026-10-11

## [0.10.17] - 2026-10-11

## [0.10.16] - 2026-10-11

## [0.10.15] - 2026-10-11

## [0.10.14] - 2026-10-11

## [0.10.13] - 2026-10-10

## [0.10.12] - 2026-10-10

## [0.10.11] - 2026-10-10

## [0.10.10] - 2026-10-10

## [0.10.9] - 2026-10-10

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

## [0.10.3] - 2026-10-08

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

## [0.10.0] - 2026-10-08

- Map `mcp.jwksUri` to the API MCP signing-key endpoint. Keep the public issuer separate.
- Cut chart changelog release sections during release preparation.
