# Local platform footprint

Measured on 2026-08-09 at approximately 11:13 CEST after the complete local
platform, the generated `fixture` API and worker, a PostgreSQL backup, and the
restore proof had reached steady state. The sample was taken with
`kubectl top pods --all-namespaces` and `kubectl top nodes` after a 30-second
idle period.

| Namespace | Component | CPU | Memory working set |
|---|---|---:|---:|
| cert-manager | cert-manager | 1m | 40 MiB |
| cert-manager | cainjector | 1m | 56 MiB |
| cert-manager | webhook | 1m | 24 MiB |
| cnpg-system | Barman Cloud plugin | 1m | 21 MiB |
| cnpg-system | CloudNativePG operator | 2m | 54 MiB |
| fixture | API | 1m | 6 MiB |
| fixture | worker | 2m | 6 MiB |
| flux-system | Helm controller | 1m | 113 MiB |
| flux-system | Kustomize controller | 1m | 153 MiB |
| flux-system | source controller | 1m | 111 MiB |
| kube-system | CoreDNS | 1m | 30 MiB |
| kube-system | local-path provisioner | 1m | 19 MiB |
| kube-system | metrics server | 3m | 26 MiB |
| observability | Alertmanager | 1m | 47 MiB |
| observability-agents | Alloy | 5m | 108 MiB |
| observability | Grafana | 5m | 353 MiB |
| observability | kube-state-metrics | 1m | 31 MiB |
| observability | Prometheus operator | 2m | 33 MiB |
| observability-agents | node exporter | 1m | 19 MiB |
| observability | Loki | 3m | 110 MiB |
| observability | Loki gateway | 1m | 31 MiB |
| observability | Prometheus | 10m | 694 MiB |
| observability | Tempo | 2m | 93 MiB |
| postgres | PostgreSQL plus Barman sidecar | 5m | 134 MiB |
| postgres | restore-test Pushgateway | 0m | 20 MiB |
| traefik | Traefik | 1m | 32 MiB |
| **Pod subtotal** | **26 running pods, excludes replaced storage** | **54m** | **2,364 MiB (2.31 GiB)** |

The table excludes the retired object-storage pod, which used 1m CPU and
113 MiB in the August sample. The subtotal is historical and does not include
the replacement RustFS pod. It also leaves out Keycloak (3m, 645 MiB) and the
Keycloak operator (5m, 261 MiB), which the local cluster no longer runs since
Baukit 0.18.0. The node total below still includes them.

The optional `keycloak` base (Keycloak 26.8.2, `KC_CACHE=local`, one realm) measured **448m CPU and
648 MiB** in platform-e2e on 2026-11-21, sampled by `kubectl top` seconds after the realm import,
so the CPU figure still includes startup work. It runs with 100m/640Mi requests and a 1 CPU/1 GiB
limit.

On 2026-10-04, the isolated RustFS 1.0.1 proof cluster reported **5m CPU and
67 MiB** for RustFS after AWS CLI object round trips, Barman WAL archive and
restore, and a Loki chunk flush. It used the committed 50m/128Mi requests and
400m/384Mi limits with a 2 GiB PVC. This is a component sample after test
traffic, not a new measurement of the complete platform at idle.

The August k3d node reported **123m CPU and 6,452 MiB (6.30 GiB) memory** in total,
against 24 allocatable CPUs and 48,954,860 KiB (46.69 GiB) allocatable memory.
That node sample includes the retired storage pod. The difference from the pod
subtotal includes k3s/containerd, the Kubernetes node processes, kernel working
set, and other node-level accounting.

## Falco, falcosidekick and kured

Measured on 2026-11-15 between 16:42 and 16:45 UTC on the e2e cluster (`deploy/platform/e2e/run.sh`,
k3s on cgroup v2, every base except `hcloud` and `posthog`), about 20 minutes after the platform was
Ready and 2 minutes after the last Falco rules reload. Three `kubectl top pods` samples one minute apart:

| Namespace | Component | CPU | Memory working set |
|---|---|---:|---:|
| falco | Falco (`modern_ebpf`, one node) | 24-58m | 189-205 MiB |
| falco | falcosidekick | 1m | 17-19 MiB |
| kured | kured | 0-1m | 11-12 MiB |

Falco's CPU follows the syscall rate of everything on the shared WSL2 kernel, not only the cluster, so
it moves with other load on the host. The FA0 spike saw 22-85m and 254-321 MiB for Falco on its own
cluster. Falco requests 100m and 384 MiB and is limited to 1 CPU and 1 GiB; falcosidekick requests
10m/32 MiB with a 100m/64 MiB limit, which leaves both well inside their limits. The whole e2e node
reported 310m CPU and 6,005 MiB in the same minute.

## PostgreSQL connection budget

A PgBouncer `Pooler` (transaction mode, one pod requesting 10m CPU and 32 MiB,
limited to 200m and 128 MiB) runs in front of the shared cluster, whose
`max_connections` is 175. Only the API goes through it. The worker, the
migration Job and the seed Job connect to `postgres-cluster-rw` directly,
because transaction pooling drops their startup `statement_timeout` (the worker
derives it from the job timeout) and the pooler's `query_timeout` of 35 s would
cut a longer job. The baukit-app chart wires that split with
`backing.postgres.shared.directUrlSecretRef`.

| Pool | Size | Set in |
|---|---:|---|
| API pool per pod, to PgBouncer (`database.max_connections`) | 10 | `baukit-config` |
| PgBouncer `default_pool_size` per database and user | 10 | `postgres-cluster/pooler.yaml` |
| PgBouncer `reserve_pool_size` | 2 | `postgres-cluster/pooler.yaml` |
| PgBouncer `max_db_connections` per database | 12 | `postgres-cluster/pooler.yaml` |
| Worker pool per pod, direct (`database.max_connections`) | 5 | `baukit-app` chart |
| Tenant `connectionLimit`, for the database and for each app login | 30 | `components/tenant-database` |
| Keycloak owner `connectionLimit` | 12 | `keycloak/database.yaml` |
| PostgreSQL `max_connections` | 175 | `postgres-cluster/cluster.yaml` |

The 30 connections of a tenant database cover a rollout of one worker, the migration Job and
API listeners, as "Connection budget" in `postgres-cluster/README.md` adds up. Any
number of API pods shares the 12 pooled server connections, so adding API replicas
does not raise the load on PostgreSQL unless the API listens for notifications.
Each extra worker replica does: run a second worker only after lowering
`<PREFIX>__DATABASE__MAX_CONNECTIONS` for the worker or raising the limit, and
check the release with `lint/connection_budget.py`. Five tenants at 30 (150),
Keycloak's 12, CNPG's own connections and the 3 superuser slots fit
in 175. Through the pooler the
timeouts set in PostgreSQL replace the API's startup options
(see "Timeouts through the pooler" in `postgres-cluster/README.md`). `deploy/platform/lint/test_postgres_tenant_isolation.py` and
`deploy/platform/lint/test_connection_budget.py` read these values from the manifests
and fail when the budget no longer fits. The pooler pod is not in
the August sample above.

## Testing-node sizing implication

A testing node should not be sized at 8 GiB: this idle sample already consumed
6.30 GiB at node level and startup, reconciliation, restore, and test workloads
produce short-lived peaks. A **4 vCPU / 16 GiB** node is a reasonable minimum
for the single-node testing flavor, leaving roughly 2.5x idle-memory headroom;
use 8 vCPU / 16 GiB if faster simultaneous Helm reconciliation and restore
proofs are important. Re-measure on the intended Hetzner instance before
locking I3a sizing.

## Caveats

`kubectl top` reports cAdvisor memory working set, not strict process RSS, and
its point-in-time CPU sample can miss bursts. k3d also runs k3s inside a Docker
container on WSL2, so node memory includes a different kernel/container layer
than a real Hetzner VM. The host was deliberately unconstrained (24 CPUs and
46.69 GiB allocatable), so these numbers prove the idle footprint but not
behavior under CPU or memory pressure.
