# Platform e2e

`run.sh` (or `make platform-e2e`) builds a disposable k3d cluster, composes the platform with Flux from a
snapshot of the working tree and runs the chainsaw suites in `tests/`. It deletes the cluster on exit,
also on Ctrl-C.

```bash
deploy/platform/e2e/run.sh                     # every suite
deploy/platform/e2e/run.sh --suite smoke       # one suite
deploy/platform/e2e/run.sh --suite netpol --suite ingress # several suites
deploy/platform/e2e/run.sh --keep              # keep the cluster; the KUBECONFIG path is printed
deploy/platform/e2e/run.sh --cluster-name ph-x # another cluster name
deploy/platform/e2e/run.sh --without kyverno-policies # leave out Flux Kustomization e2e-kyverno-policies
deploy/platform/e2e/run.sh --three-nodes       # one server and two agents, see "Three nodes"
```

The cluster comes from `k3d_create_local_cluster` in `../local-git-http.sh`, the helper the lifecycle uses. The API
and load balancer bind 127.0.0.1 and the snapshot server binds the k3d network gateway. The cluster network is the
first `/24` in `10.89.100-199` that overlaps no IPv4 subnet of a Docker network and whose gateway `.1`
no running container publishes a port on (override with
`BAUKIT_E2E_SUBNET`). If `k3d cluster create` still fails with `Pool overlaps`, the runner retries with the
next free `/24`, up to 5 attempts, unless `BAUKIT_E2E_SUBNET` is set. The subnet sits inside the `nodeCIDR` of
`../overlays/local/cluster-network`, so the node-cidr NetworkPolicies admit the API server. Every base with
such a policy is composed through a component that adds `node-cidr`. Tools come from `.tools/bin` first
(`scripts/install-deploy-tools.sh`); a missing tool exits 2. The kubeconfig and snapshot live in a
private directory under `BAUKIT_E2E_STATE_DIR` (default `~/.local/state/baukit-platform-e2e`); the
default kubeconfig is never touched.

When `BAUKIT_HEAVY_SLOT_DIR` is set, the runner first leases one `docker-heavy` slot there through
`templates/common/__strict__/scripts/gate_locks.py lease`: it waits for a free
`docker-heavy.slot-<n>.lock` (2 by default, `BAUKIT_GATE_RESOURCE_CAPACITY` changes it) and runs under
it. It skips the lease when `BAUKIT_HEAVY_SLOT_HELD` names a `docker-heavy` slot, which the gate's
`platform-e2e` step sets for the slot it leased. Without the directory there is no slot wait. Before it
creates the cluster the runner takes `flock` on `${XDG_CACHE_HOME:-~/.cache}/baukit/platform-e2e.lock`
(override with `BAUKIT_E2E_CLUSTER_LOCK`). After k3d creates the cluster it
waits up to 2 minutes for a node to register and prints the server's last 30 log lines if none does.
The cluster runs on k3s's embedded etcd (`--cluster-init`). The default SQLite datastore through kine
exits fatally on a failed commit when a starved host cancels its request, which restarted servers
mid-run. On etcd, k3s turns leader election on, and a missed lease renewal exits the server too. So
the controller manager, cloud controller manager and scheduler run with `leader-elect=false`. k3s's
own wrangler leases get 180s/150s/10s through the `CATTLE_ELECTION_*` env. `platform_local_etcd_args`
in `local-git-http.sh` prints these k3d args for this cluster and the local ones. It holds no product
gate lock such as `android.lock` or `browser.lock`.

Only this cluster also runs etcd with `unsafe-no-fsync`. etcd blocks every read and write while it syncs a commit to
disk, so a busy host disk stalls the API server, and webhook calls time out. Without the sync, etcd keeps
its data when k3s or its container restarts, but a crash of the host can corrupt it. The run deletes the cluster anyway.
The local clusters live on and keep the sync.

`--without NAME` drops `e2e-NAME` from the rendered overlay and from every `dependsOn` list. It is for
debugging and for measuring while a known blocker is open; a run with it is not a passing gate. If the
platform does not converge, the runner prints every Kustomization and HelmRelease that is not Ready
with its condition message, and every Pending pod with the scheduler's message. The node has the
memory of a hosted CI runner, and as there, four suites run at once. The overlay therefore sets
`preemptionPolicy: Never` on `platform-standard`: a pod that finds no room waits until another suite ends,
and evicts no database of a suite that is still running.

`overlay/` holds the GitRepository and one Flux Kustomization per base. It composes every base except
`hcloud` and `posthog`, plus:

- `components/observability`: the local observability component, which brings the `alertmanager-routing`
  Secret and `alert-sink` in `observability`. The sink stores each notification and serves them on
  `GET /alerts`;
- `components/kyverno-policies`: the policy library plus the registry allowlist, which admits the
  public registries the platform pulls from and `localhost/baukit-e2e/`;
- `components/falco`: the falco base plus `../components/falco-shared-kernel`, because the e2e cluster
  shares the host kernel with Docker and other clusters, and the node-cidr component for the k8saudit
  webhook policy;
- `components/tenant`: the `e2e-tenant` namespace built from `../components/tenant` and the echo
  app, deployed with `deploy/chart/baukit-app` from the image the runner builds in `echo/`;
- `components/keycloak`: the keycloak base with the in-cluster URL as `KC_HOSTNAME` and an `e2e`
  realm that passes `keycloak_policy.py --environment-class lab`. `run.sh` creates its database,
  admin and realm Secrets, and `tests/keycloak` imports the realm and fetches its discovery
  document. It adds `../components/keycloak-cluster-issuer`, so the realm's client `e2e-assertion`
  authenticates with a ServiceAccount token.

`redis` is left out because it and `redis-ha` own the same objects in `platform-redis`; the overlay
composes `redis-ha`. `emulator-slots` is left out because it mounts `/dev/kvm` from the node, which
CI runners do not promise; `emulator-slots/test_emulator_slots.py` covers its render.

## Three nodes

`run.sh --three-nodes` (or `make platform-e2e-nodes`) builds one server and two agents and runs the suites
in which a connection between nodes matters: `tests/netpol`, `tests/admission`, `tests/traefik-edge` and
everything in `node-tests/`. The gate step `platform-e2e-nodes` runs it in the release tier only.

It has its own cluster name (`baukit-platform-e2e-nodes`), lock file and artifacts directory
(`.ci-gate/platform-e2e-nodes/`). The ports, the subnet and the state directory are new for each run, and
the cleanup deletes only its own cluster.

- The server has the taint `node-role.kubernetes.io/control-plane:NoSchedule`, so every webhook runs on an
  agent and the API server calls it from another node. Flannel sends such a call from the first address
  of the server's pod CIDR, which lies outside `nodeCIDR`. `overlay-three-nodes/` adds these addresses to
  the NetworkPolicies, as the bare metal and Hetzner overlays do.
- The server may use 3200m of memory and each agent 6200m. Together that is the 15600m of the one-node
  cluster. To fit, the run leaves out `falco`, `keycloak`, `redis`, `redis-ca` and `kured`, which no suite
  here needs. The netpol suite prints a SKIP line for each row of a namespace that is absent.
- `tests/netpol` runs with `--across-nodes`. A probe pod starts on a node without an endpoint of its
  destination, and `host: node` is the server. The suite fails unless at least one allowed and one denied
  connection went from one node to another.
- `tests/traefik-edge` calls every node from two containers. The node with the Traefik pod must pass on each
  container's address. The two nodes without one must refuse, although a svclb pod runs there.
- A suite that runs here reads a pod's port with `kubectl port-forward`, which ends on the pod's own node.
  `kubectl get --raw .../proxy/...` connects from the server, and the NetworkPolicies deny that.
- `node-tests/webhook-placement` checks that no admission webhook runs on the server and that the calls to
  cert-manager, CNPG and the Prometheus operator arrive.
- `node-tests/postgres-replica-failover` deletes the primary of a cluster with two instances and waits
  until the client writes to the instance on the other node. `tests/postgres-failover` has one instance,
  whose volume ties it to its node, so it stays in the one-node run.

## k3s hardening checks

The cluster gets the k3s server flags from `platform_k3s_server_args` in `../local-git-http.sh`
(secrets encryption, the audit policy and Pod Security config from `../k3s/`, `--protect-kernel-defaults`).
Three checks prove they bite:

- before Flux and Kyverno, `check_pod_security_default` in `k3s-checks.sh` creates an unlabeled namespace
  and server-side dry-runs a privileged pod (rejected by `baseline`) and a plain pod (admitted with a
  `restricted` warning), then a privileged pod in `kube-system` (admitted). Once Kyverno runs,
  `require-psa-labels` denies unlabeled namespaces, so this check cannot run later;
- `tests/k3s-hardening` streams the etcd member files (`snap/db` and the WAL) out of the server container
  once and counts the Secret key, its plaintext value and `k8s:enc:` with the host's grep. It requires the
  Secret row, a `k8s:enc:` envelope and no plaintext, then creates a Secret and polls Loki for its audit event
  (`{service="kube-audit"}`) and checks the event carries no request body;
- after the suites, `kube_bench_report` runs kube-bench (`k3s-cis-1.9`, image pinned by digest) as a Job
  in `kube-system` and prints `kube-bench k3s-cis-1.9 total: N PASS, N FAIL, N WARN, N INFO`, then the same
  line for the `etcd` section. k3d has no journald, so the audits' `journalctl -u k3s` would find no
  component args; the runner copies the `Running kube-*` lines from `docker logs` of the server into the
  `kube-bench-journal` ConfigMap and puts a `journalctl` that prints them first on the Job's `PATH`.
  `kube_bench_skips` lists the four skipped checks with a reason each. Any FAIL fails the step; WARN (manual
  checks) is report only. The full report is `kube-bench.txt` in the artifacts.

The last line, `platform-e2e cluster time Ns, exit S`, counts from cluster creation to the end of cleanup and leaves out lock and slot waits.

Artifacts land in `.ci-gate/platform-e2e/`: the chainsaw JUnit report, events, policy reports, Flux
status, NetworkPolicies, Jobs, pod logs and `docker-stats.log`, sampled every 15 seconds.

## NetworkPolicy matrix

`tests/netpol/probe.py` runs each row of `tests/netpol/matrix.yaml` from its own pod: the echo image with
the row's labels, in the row's source namespace, 16 rows at a time. kube-router admits a new pod late,
so a probe waits until the pod's firewall chain exists on its node (`iptables-save` through
`docker exec`) and a DNS lookup from the pod works. With the nf_tables backend `iptables-save` reads
sets and rules in separate calls, so a set that kube-router swaps in between fails the dump with "Set with
index N in kernel doesn't exist". The probe counts such a dump as not fenced yet and reads again on the next
poll. Only then does it connect. A destination Service
without a ready endpoint, a failed DNS lookup or a pod that never got that far is an ERROR line, not a
verdict. An allow row gets three attempts and a deny row gets one. After the connect the probe reads the
chain again. If kube-router dropped it or fell back to the default egress chain during the probe, the
verdict is void and the row starts over in a fresh pod, once. A second drop is an ERROR line.

```bash
python3 tests/netpol/probe.py --rows 5 12        # some rows, against the cluster in KUBECONFIG
python3 tests/netpol/probe.py --matrix tests/netpol/posthog-matrix.yaml
```

`validate.sh` runs `tests/netpol/check_matrix.py`, which fails when a row names a namespace, label set,
Service or port that the e2e overlay does not render. The PostHog fence rows sit in
`posthog-matrix.yaml`, since the overlay leaves out posthog. They are checked against the posthog base
and need a cluster that composes it.

`tests/ingress` installs the echo app with `baukit-app` and the chart's default
`networkPolicy.ingressController`, reaches it through the Traefik Service by Host header, and reuses
the probe runner to show that Traefik's pods get in and a pod from another namespace does not, even
with Traefik's labels. The same release enables the chart's `web` component with the stand-in web
image the runner builds in `web/`. It starts on a read-only root, writes `/tmp/baukit-web/runtime-config.json`
from `BAUKIT_WEB_API_URL` and exits without it, like a product web image. The suite reaches it on its
own host through Traefik, reads the runtime config, checks that only `/tmp` and `/var/cache/nginx`
take writes, and runs the same probe rows against its Service. The image builds from the echo
image's digest-pinned nginx base; k3d imports it, so it has no registry digest of its own.

## Disruption suites

These cases show that requests and jobs survive disruptions of the pods and nodes that serve them.

- `tests/api-disruption` installs two echo API replicas behind Traefik. `edge-load.sh` starts a loader
  pod (the echo image, with the Traefik ClusterIP as `EDGE_IP`) that requests the host over HTTPS about
  eight times a second and prints a summary. An image tag change
  from `echo:local` to `echo:next` (both tags `run.sh` imports) must finish with zero failed
  requests. A force-deleted replica skips the preStop drain, so up to `kill_shed_budget` (12)
  requests may fail before Traefik drops its endpoint, and the replacement must become ready.
- `tests/node-drain` runs `kubectl drain --dry-run=server` on every node and fails when a
  PodDisruptionBudget still blocks an eviction after three minutes. Other suites kill pods at the same
  time, which can hold a budget at zero for a moment, so it retries inside that window.
- `tests/postgres-failover` creates a single-instance CNPG cluster in `e2e-tenant`, deletes its primary
  pod and waits for a client pod that queries every second to succeed against the recreated instance
  without restarting. A two-instance switchover would need a replica and its base backup on a cluster
  sized for one instance, so the suite covers the single-instance case the local and small overlays run.
  Its client inserts one row per second, and the suite records the recovery time and data-loss
  window described below.
- `tests/postgres-failover` and `tests/node-drain` also run a generated backend built with the trace
  feature, each with its own CNPG cluster. `trace-fixture.sh` builds and deploys it. Only
  its migrate Job logs in as the owner of the tables. The API and worker log in as
  `trace_fixture_app`, which has the rights that the product's migrations grant.
  `trace_workload.py` writes and pulls items in a Job, which also queues jobs for the worker. The
  traffic runs while the primary is gone, and while the API and worker pods go through the Eviction
  API. The API and worker write traces to a PVC. Before the suite ends it copies them to
  `traces/<suite>/` in the artifacts directory, and `baukit models trace --collect` must accept the
  JobLease and SyncPull traces. `node-drain` checks JobLease on both sides of the eviction, but SyncPull
  only for the evicted API pod: its replacement never saw the owner's first writes, which the model
  starts from. The suite prints the replacement's trace file and keeps it in
  `traces/node-drain/left-out/`. `run.sh` needs `cargo`, `java`, `rsync` and tla2tools
  (`scripts/install-deploy-tools.sh --only tla2tools`) when one of these suites or `secret-reload` is selected.
- The trace fixture exports its spans to the OTel Collector. After the trace check, `node-drain`
  starts the API again and runs `trace-fixture.sh otlp`: a pull with a cursor past the owner's
  revision gets 409 `resync_required`, and `otlp_trace.py` fails unless Tempo returns that request's
  trace, found by its `traceparent`, with the 409 span and the SyncPull `Begin` protocol event.
- `tests/canary` starts the release with the canary off and turns it on with the chart README's
  steps for a running release, while a probe through Traefik must get only 200s. It then promotes a
  release whose only requests come from the chart's `canary.traffic`
  loadtester and that never answered a 5xx. A second promotion runs under `edge-load.sh` and must fail
  no request. Then the `echo-faulty` image answers the loadtester with 500 and fails the pre-rollout
  webhook twice, and the suite fails if the route gives it any weight. The `echo-fading` image passes
  that webhook, answers 500 afterwards and fails the error gate twice. Flagger leaves the primary on the
  healthy image both times. The test namespace is not a tenant, so the suite
  adds a NetworkPolicy in `flagger-system` that lets Flagger reach its loadtester, and removes it.
- `tests/flags` installs the chart with `flags.enabled`, patches the flagd ConfigMap to flip
  `new-checkout`, and reads the new value over OFREP from the same flagd pod with no restart.
- `tests/redis-tls` runs a second `redis-ha` with the ACL and TLS components in its own namespace. Server
  and client certificates renew every two minutes while a client with a certificate runs rate-limit
  decisions over new and held connections. No decision may fail, and no container may crash.
  `container_restarts.py` accepts a restart only when the kubelet's event names the liveness probe and
  the container then ended with exit code 0, which a container that hangs does not. The suite also
  checks that Redis refuses a certificate of another CA, that a password still works, that a
  removed ACL user is cut off, and that the Sentinels keep their quorum while the mounted key does not
  fit the certificate.
- `tests/secret-reload` installs the API image of the trace fixture without a database and with its
  ops admin token in a mounted Secret. It patches the Secret and waits until `PUT /ops/log-level`
  accepts the new token. The old token must then get 401, from the same pod with no restart.
- `tests/stop-sequence` runs "Stop the old release before the new one starts" of
  `docs/migrations/release-order.md` on a tenant's HelmRelease with a worker, a migrate Job, a canary and an HPA.
  The HelmRelease stays suspended while Flux applies the next release. The first release after the stop never gets
  ready, the second one works. A watch records all pods, and none may have the old image.
- `tests/database-rotation` stamps `../components/tenant-database` for a tenant. The app pod waits with
  an event that names the empty Secret and starts once Kyverno fills it. After CNPG rotates the other
  login, a probe moves to it without a failed login, directly and through the pooler. A placeholder that is deleted and created again is filled
  without a rotation, and the tenant's admin cannot change the copy.
- `tests/database-certificate` adds `../components/tenant-database-certificate` for two tenants. Each logs in
  directly with its certificate. A probe that logs in all the time must not fail while CNPG renews the
  certificate and Kyverno copies it. PostgreSQL refuses the certificate of the other tenant, one of another CA,
  a password on the certificate login and the other database, each next to a login that works. The
  certificate of the migration login creates a table, and that of the processes cannot act as the owner.
- `tests/database-roles` moves a database whose logins own the schema to app logins, in the order of the
  README of `../components/tenant-database`, with its two SQL scripts and its query. `before.yaml` is that
  component as it was. The chart's migrate Job runs at each step. The app login must then fail to create,
  alter, drop and truncate a table, to take the owner's role and to read `_sqlx_migrations`. Two later releases
  each add a table, the second after a rotation of the migration login, and the app login uses both.
  The group of the app logins also joins two roles `WITH INHERIT FALSE`, one listed in `inRoles` and one that
  another role granted. CNPG must keep that option, and the logins have the rights only after `SET ROLE`.
  The SQL runs as a superuser that lives for this suite, from a pod in its own namespace, so that the
  suite execs into no pod of `postgres`.

The four suites with a database on the shared `postgres-cluster` drop it when they end. They delete their namespace, and
then `end-sessions.sh DATABASE...` ends the sessions that PgBouncer still holds. Without that, PostgreSQL refuses to drop
the database for ten minutes. A cleanup that leaves something behind fails the suite.

## Continuity records

`tests/postgres-failover` and `tests/backup-restore` measure what a product sets as `[continuity]`
in `baukit.toml`. Each writes `continuity/<suite>.json` under `BAUKIT_E2E_ARTIFACTS` (`run.sh` exports
its artifacts directory) through `continuity.py record`, in the format of
`fixtures/continuity/result-v1.schema.json`.

| Suite | Recovery time | Data-loss window | Default targets |
| --- | --- | --- | --- |
| `postgres-failover` | primary pod deleted to the client's first acknowledged insert | the client's last acknowledged insert before the deletion minus the newest of those rows left afterwards | RTO 240 s, RPO 0 s |
| `backup-restore` | source cluster deleted to the sentinel read from the restored cluster | a row written after the backup and right before the deletion minus the newest row the restore holds | RTO 1800 s, RPO 900 s |

The restore replays only archived WAL, so the last row of `backup-restore` is often lost and its
window covers the time since the last archived segment. `BAUKIT_E2E_FAILOVER_RTO_SECONDS`,
`BAUKIT_E2E_FAILOVER_RPO_SECONDS`, `BAUKIT_E2E_RESTORE_RTO_SECONDS` and
`BAUKIT_E2E_RESTORE_RPO_SECONDS` change the targets. A value above its target writes the record with
`"passed": false` and fails the suite.

`tests/restore-test-cronjob` writes `continuity/restore-test-cronjob.json` from the `restore drill
timing:` line of the CronJob: restore start to verified sentinel is the recovery time, against the
`BAUKIT_E2E_RESTORE_*` targets. When `BAUKIT_EVIDENCE_COSIGN_KEY` names a cosign key, `run.sh` signs
every record with `continuity.py sign` after the suites pass, for `baukit evidence`
(`BAUKIT_EVIDENCE_SIGNING_CONFIG` adds a signing config). `test_continuity.py` covers the measurement and runs in
`platform-validate`.

## Keycloak client assertions

`tests/keycloak-client-assertion` installs the app chart with `serviceAccount.projectedToken` and runs
`client_assertion.py` from the host, with that token and a port-forward to Keycloak. It gets client
credentials, signs `e2e-user` in and exchanges the code, and introspects both access tokens. Then it
reads every Secret and ConfigMap of the cluster, realm files included, and fails if one holds a client
secret. Three steps require `invalid_client`: for a token of another ServiceAccount, for one with another
audience and for an expired one. Each sends an accepted token first, and the first two check that the
refused token differs from it in that one claim.

Kubernetes issues no token for less than ten minutes, so the last step waits up to eleven minutes and
the suite holds one of the four parallel slots for that long. The echo app serves the projected token on
its ops port at `/projected-token`, because Falco reports a process that `kubectl exec` starts in an app
container. `test_client_assertion.py` runs the checks against a fake Keycloak in `platform-validate`.

## Tenant policies in Deny

`tests/admission` covers every policy that already denies. `tests/tenant-policies` covers the tenant
rules that still run in Audit: `disallow-secrets-in-env`,
`require-workload-netpol`, `require-memory-limit-equals-request`, `require-pdb-for-replicated`,
`require-priorityclass`, `require-pod-antiaffinity` and `restrict-secret-list-rbac`. The platform keeps
them in Audit. The suite reads each live policy, and `deny_copy.py` turns it into `e2e-deny-<policy>`
with `validationActions: [Deny]`, background scanning off and a namespace selector on
`baukit.dev/e2e-deny-copy=<policy>`. Only the namespace `e2e-deny-<policy>` carries that label, and the
copy drops cluster-scoped resources such as ClusterRoles, so no other namespace sees a Deny.

Each `cases/<policy>/` holds `deny.yaml`, `admit.yaml` and an optional `setup.yaml`, like
`tests/admission`. The deny manifest must fail with `Policy e2e-deny-<policy> failed:` and the admit
manifest must pass every policy in the cluster. Tenant namespaces wait for the `generate-tenant-defaults`
objects first, so the generated NetworkPolicies and LimitRange take part. `require-workload-netpol`
denies a pod that only the generated `default-deny` and `allow-dns-egress` select.
`require-memory-limit-equals-request` runs in a namespace that is not a tenant, because the generated
LimitRange gives every tenant container a 500m CPU limit by default and the policy forbids CPU limits.
`restrict-secret-list-rbac` exempts tenants, so it also runs outside one.

The `generated-defaults` step checks the generated objects, server-side dry-runs each one as Kyverno
wrote it (every Deny policy must admit it), deletes `default-deny` and waits for Kyverno to recreate it.
`test_deny_copy.py` fails when an Audit ValidatingPolicy outside its list of older rules has no case,
when a case names another namespace, or when a case manifest is a kind the policy does not match.

## Persistent clusters

`persistent.sh` runs suites against a cluster that outlives the run, by default `k3d-platform-local`:

```bash
deploy/platform/e2e/persistent.sh                                   # admission, netpol, falco, alert-pipeline
deploy/platform/e2e/persistent.sh --suite netpol --suite falco
deploy/platform/e2e/persistent.sh --context k3d-other-cluster
```

It pins the context in a private kubeconfig, imports the echo image, suspends the Flux Kustomization
`local-registry-allowlist` and adds `localhost/baukit-e2e/` to `kyverno/baukit-registry-allowlist`,
then installs the `e2e-tenant` namespace (without its Flux objects) and the echo app with Helm. Chainsaw
creates its own namespace per suite. On exit it uninstalls the echo app, deletes `e2e-tenant`, resumes
the Kustomization, waits for it to be Ready and fails if the allowlist still admits `localhost/baukit-e2e/`.

The suites read `BAUKIT_E2E_PROFILE=persistent`, which `persistent.sh` sets and `run.sh` does not:

- netpol passes `--skip-absent-namespaces` to `probe.py`. A row whose source or destination namespace
  does not exist prints a `SKIP` line naming the namespace and counts in the summary; local skips kured.
- falco's noise check counts only events with `k8s.ns.name`. A shared host's other Docker containers
  raise Critical events without Kubernetes metadata. The window opens when the suite creates its first
  trigger instead of at Falco's start, because Falco outlives earlier runs. On the e2e cluster every
  Warning+ event since Falco's start counts.

`falco-events.sh` adds the rule and namespace as LogQL line filters, so a busy cluster's other events do
not fill Loki's 5000-line page before the trigger's event.

## Adding a suite

Add `tests/<feature>/chainsaw-test.yaml`. Copy `smoke/` for cluster-wide checks and `alert-pipeline/` for
a test that creates objects and polls for an effect.
