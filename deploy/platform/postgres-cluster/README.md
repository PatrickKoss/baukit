# Reusable PostgreSQL cluster base

This base is a reusable starting point for one CloudNativePG cluster. It creates
the `postgres` namespace, one deliberately non-HA PostgreSQL instance, a 10 GiB
PVC on the cluster's default StorageClass, plugin-based WAL/base backups, a
daily base-backup schedule, and a monthly restore proof that overlays switch on. It is a
template: consumers should patch names and instantiate it once per desired
cluster rather than treating it as a platform singleton.

The primary and restore-test clusters take PostgreSQL 18 from the `postgresql`
`ImageCatalog` in `image-catalog.yaml`, which pins
`ghcr.io/cloudnative-pg/postgresql:18.7-system-trixie` by its multi-arch index
digest, matching the operator default image flavor. A patch release changes
only the catalog. CNPG manages its own data directory and PVC mounts; the
Docker Official Image mount convention does not apply here. Recreate local
clusters and PVCs when switching major versions.

18.7 is the newest PostgreSQL 18 release with a `system-trixie` image. CNPG 1.31
uses PostgreSQL 19 for new clusters that name no image; the catalog and the
operator's `POSTGRES_IMAGE_NAME` keep the major at 18. Moving to 19 is a separate
migration: add a `major: 19` catalog entry, then upgrade the cluster with CNPG's
offline in-place major upgrade or a new cluster imported from the old one.

The cluster uses only the Barman Cloud CNPG-I plugin path: `ObjectStore`,
`Cluster.spec.plugins` with `isWALArchiver: true`, and a plugin-method
`ScheduledBackup`. The removed-in-a-future-release in-tree backup integration is
not configured.

## Overlay requirements

Before reconciliation, an overlay must:

- reconcile the `cnpg` base (and therefore cert-manager) first, normally through
  Flux `Kustomization.spec.dependsOn`;
- replace `s3://__OVERLAY_REQUIRED__/` with its complete bucket/prefix and add
  `ObjectStore.spec.configuration.endpointURL` when using a non-AWS S3 service;
- create `postgres-backup-credentials` in this namespace with
  `ACCESS_KEY_ID` and `ACCESS_SECRET_KEY` keys (and patch optional session-token
  or CA references when the provider requires them);
- create `product-db-credentials`, type `kubernetes.io/basic-auth`, with
  `username: product_owner` and a generated `password`, or patch the initial
  database, owner, and Secret reference to the first real product;
- ensure a default StorageClass exists and patch storage/resources from measured
  load if the small defaults are insufficient;
- ensure the Prometheus Operator CRDs exist before applying the included
  `PodMonitor`, `ServiceMonitor` and `PrometheusRule`, and configure Prometheus selectors to
  admit resources labeled `app.kubernetes.io/part-of: baukit-platform`;
- set the restore CronJob to `spec.suspend: false`, as the local, hetzner and
  baremetal overlays do, once its StorageClass fits: one with Delete policy in
  the `RESTORE_STORAGE_CLASS` env if the default class retains volumes (Hetzner
  `hcloud-volumes`), and `RESTORE_VOLUME_ON_NODE_DISK: "false"` if its volumes
  do not lie on the disk of the node.

## Connection pooling

`pooler.yaml` runs a CNPG `Pooler` named `postgres-cluster-pooler-rw`: PgBouncer
1.26.1 in transaction mode in front of the primary, with its own Service of the
same name on port 5432. `pooler-podmonitor.yaml` scrapes its exporter on port
9127 (`cnpg_pgbouncer_*`), and `allow-postgres-pooler` admits the same
`baukit.dev/postgres-client` pods as the instances. Products point their
connection string at `postgres-cluster-pooler-rw.postgres.svc.cluster.local`.

Transaction mode hands a server connection to a client for one transaction
only. `max_prepared_statements: 200` keeps sqlx's named prepared statements
working, but session state does not survive: `LISTEN`, session advisory locks
and plain `SET`. A worker that listens for notifications keeps one direct
connection to `postgres-cluster-rw` for the listener.

The base runs one pooler pod, so it has no PDB. The baremetal overlay runs two
on different nodes with a PDB of `maxUnavailable: 1`.

### Connection budget

| Setting | Value | Where |
|---|---:|---|
| API pool per pod, to PgBouncer (`database.max_connections`) | 10 | `baukit-config` default |
| Worker pool per pod, direct (`database.max_connections`) | 5 | app chart, `shared` mode with `directUrlSecretRef` |
| Listener per worker pod, and per API pod with `database.listen_url` | 1 | `baukit-config` |
| PgBouncer `default_pool_size` per database and user | 10 | `pooler.yaml` |
| PgBouncer `reserve_pool_size` | 2 | `pooler.yaml` |
| PgBouncer `max_db_connections` per database | 12 | `pooler.yaml` |
| PgBouncer `max_client_conn` | 500 | `pooler.yaml` |
| Tenant `connectionLimit`, for the database and for each of its two app logins | 30 | `components/tenant-database` |
| Certificate login `connectionLimit` | 12 | `components/tenant-database-certificate` |
| Migration login `connectionLimit`, password or certificate | 2 | `components/tenant-database`, `components/tenant-database-certificate` |
| Keycloak pool (`KC_DB_POOL_MAX_SIZE`) | 10 | `keycloak/statefulset.yaml` |
| Keycloak owner `connectionLimit` | 12 | `keycloak/database.yaml` |
| PostgreSQL `max_connections` | 175 | `cluster.yaml` |

Only API pods go through the pooler. An API pod opens up to 10 client
connections to PgBouncer, and every API pod of a product shares the same 10
server connections, plus 2 reserve ones when a client waits longer than
`reserve_pool_timeout`, capped at `max_db_connections` 12. The worker, the
migration Job and the seed Job connect to `postgres-cluster-rw` directly, so
their startup timeouts apply and no `query_timeout` cuts a long job.

A rollout needs the most connections, because old and new pods run side by side.
The sum for one product, with one worker, an API of at most four replicas and the
chart's surge of one pod:

| Connections | Password only | Password to certificate | Certificate only |
|---|---:|---:|---:|
| API and other pooled sessions | 12 | 12 | 12 |
| Two worker pods, each a pool of 5 and a listener | 12 | 6 + 6 | 12 |
| Migration Job | 1 | 1 | 1 |
| Listeners of five API pods, only with `database.listen_url` | 5 | 5 | 5 |
| Sum, limit 30 | 30 | 30 | 30 |
| Of these with the certificate login, limit 12 | 0 | 6 | 12 |
| Of these with a migration login, limit 2 | 1 | 1 | 1 |

A product without a worker runs `maintenance.enabled` instead. Its daily Job opens one direct
connection, so that release needs at most 19, and 25 while it replaces a release with a worker.
A release with both needs 31 and fails the check.

The migration login has a limit of its own, so a Job that hangs cannot take connections of the
processes beyond 2. The check also fails when the database has a migration login and the release does
not use it.

`lint/connection_budget.py` computes the sums from a rendered release and the
built database component. The platform's lint runs it on the defaults. Run it on
your own release when you set the pool, the surge, the replicas or the canary, and
pass the release that is live as `--from-app`:

```sh
helm template shop <chart> -f values.yaml > shop.yaml
kustomize build <the product's database kustomization> > database.yaml
python3 deploy/platform/lint/connection_budget.py --app shop.yaml \
  --database database.yaml --pooler deploy/platform/postgres-cluster/pooler.yaml
```

Add `--api-listens` if the API sets `database.listen_url`. If the sum does not
fit, make the worker pool smaller or patch `connectionLimit`. An operator's `psql`
also takes a connection, but only a rollout at full load uses all 30. A canary with an HPA runs
twice the API pods, so its listeners need more than the default.

While pods move from one login to the other, both share the limit of the database.
PgBouncer keeps a pool per login, but `max_db_connections` counts both and closes an
idle connection of one login when the other needs a place.

Five tenants at their limit (150), Keycloak (12), and 13 for CNPG's own connections
and the 3 superuser slots are 175. Raise `max_connections` before the sixth tenant,
and size memory with it. PostgreSQL restarts for a change of `max_connections`.

The sum leaves out two overlaps:

- A rolling restart of the pooler. The old and the new PgBouncer then each open up to
  12 server connections for one database. In a test with a light load the restart
  failed one new login and one request that waited for a connection.
- An API pod that ends in the middle of its queries. PgBouncer closes those server
  connections and opens new ones at once, while PostgreSQL still runs the old queries
  and counts both. At full load the limit can then refuse a replacement. In a test of
  four rollouts that happened once. PgBouncer tried again after 15 seconds
  (`server_login_retry`), and no query of the application failed.

### Timeouts through the pooler

baukit-config sends `statement_timeout` (29 s), `lock_timeout` (5 s) and
`idle_in_transaction_session_timeout` (60 s) as startup `options`. PgBouncer
cannot forward those to a shared server connection, so the pooler lists
`options` in `ignore_startup_parameters` and PostgreSQL carries the same values as
defaults. `cluster.yaml` sets them for the bootstrap owner with `ALTER ROLE ... SET`
in `postInitApplicationSQL`; every other tenant sets them on its database with
`ALTER DATABASE ... SET` once over a direct connection, as the README of
`components/tenant-database` shows, so nothing execs into the `postgres` namespace.
An API that overrides a timeout in its config gets the default through the pooler. The worker and
migrations run on direct connections to `postgres-cluster-rw`, where startup
options still apply: the worker's `statement_timeout` follows its job timeout
and the migration connection turns `statement_timeout` off.

PgBouncer adds two limits of its own. `query_timeout` 35 s sits above the default
`statement_timeout`, so PostgreSQL cancels a slow statement first and the
client sees its error; the pooler only cuts a server that stopped answering.
`idle_transaction_timeout` 60 s matches `idle_in_transaction_session_timeout`.
Keycloak connects directly and keeps its own timeouts.

### No client certificates through the pooler

Apps keep logging in to the pooler with a password. PgBouncer 1.26.1 does accept a
client certificate and rejects one whose common name is not the requested role, but
it cannot prove that identity to PostgreSQL. It opens its own server connection, and
with the SCRAM hash that `auth_query` returns the server login fails with `wrong
password type`. The variants in which a shared pooler worked all give the pooler a
login as any tenant: MD5 hashes, which are enough to log in and which PostgreSQL is
removing, a file with every tenant's clear-text password, which the CNPG `Pooler`
cannot mount, or a `pg_ident.conf` map from the pooler's certificate to every tenant
role. With that map, the pooler's key alone opened a direct session as a tenant. Only
one pooler per tenant avoids this. Its `serverTLSSecret` holds that tenant's
certificate and its `authQuery` returns no password. In a container test with the
configuration CNPG renders, it served its own tenant and refused every other
certificate, and its key could not log in as another tenant. That costs a `Pooler`
per tenant, so use client certificates only on direct connections to
`postgres-cluster-rw`, as `components/tenant-database-certificate` does.

## WAL volume

The instance archives every WAL file, and the ObjectStore keeps the files for its `retentionPolicy`. A
small database with a steady trickle of writes can fill the bucket with WAL long before its base
backups do. Most of that WAL is full page images: after each checkpoint, PostgreSQL logs the whole 8 KiB
page the first time it changes
([WAL configuration](https://www.postgresql.org/docs/18/wal-configuration.html)). `cluster.yaml` sets
three parameters against it:

| Parameter | Default | Here | Why |
|---|---|---|---|
| `checkpoint_timeout` | `5min` | `30min` | A page that changes all the time is logged in full twice an hour instead of twelve times |
| `max_wal_size` | `1GB` | `2GB` | With `checkpoint_completion_target` 0.9 a checkpoint starts after about 1 GiB of WAL, so the timeout decides up to 2 GiB per hour |
| `wal_compression` | `off` | `zstd` | Shrinks the full page images in `pg_wal` and on the way to a standby |

The price is crash recovery. PostgreSQL replays the WAL since the last checkpoint, at most about 1 GiB
here instead of half of that, and decompresses the images. A failover to a standby does not wait for it.

`max_wal_size` is a soft limit, and 2 GiB stays below the 30% of the 10 GiB volume at which
`BaukitCnpgWalLarge` fires. Scale it with the volume: an overlay with a smaller volume lowers
`max_wal_size` in the same patch.

`scripts/measure-postgres-wal.py` compares the defaults with these values in throwaway containers of the
catalog's image, over an idle phase, a light write load and a crash recovery. It reads the values from
`cluster.yaml`, so run it after you change them. It needs Docker and takes about two hours:

```bash
python3 scripts/measure-postgres-wal.py
```

One run on a workstation, with 5 `pgbench` transactions per second as the light load, gave per hour:

| Phase | Settings | WAL | Archive |
|---|---|---|---|
| idle, 30 minutes | PostgreSQL defaults | 0.8 MiB | 0.3 MiB |
| idle, 30 minutes | `cluster.yaml` | 0.4 MiB | 0.3 MiB |
| light writes, 60 minutes | PostgreSQL defaults | 173 MiB | 19 MiB |
| light writes, 60 minutes | `cluster.yaml` without `wal_compression` | 109 MiB | 11 MiB |
| light writes, 60 minutes | `cluster.yaml` | 19 MiB | 11 MiB |

`wal_compression` shrinks `pg_wal` and the stream to a standby. It saves nothing in the bucket, because
the archive is compressed anyway. The longer checkpoint interval is what saves there.

`BaukitCnpgWalRateHigh` fires when an instance writes more than 512 MiB of WAL per hour over 6 hours.

## Synchronous replication

An overlay with two or more instances sets
`spec.postgresql.synchronous` to `method: any`, `number: 1` and
`dataDurability: preferred`, as the baremetal overlay does. A commit then waits
for one standby to flush it, so a failover does not lose acknowledged writes.
With `preferred`, CNPG drops the standby from `synchronous_standby_names` while
it is unavailable, so the primary keeps accepting writes instead of blocking;
those commits are async until the standby is back. `required` would block
writes instead. Both fields exist in the CNPG 1.31.0 `Cluster` CRD pinned in
`deploy/platform/cnpg`.

## Node drains and PodDisruptionBudgets

The instance runs as `platform-critical` and the pushgateway as
`platform-standard`. The restore-test Job and the restore cluster it creates run
as `platform-batch`, so they evict nothing and are evicted before product pods.

The base runs one instance with `enablePDB: false`. CNPG's default primary
PodDisruptionBudget allows zero disruptions, so with one instance it blocks
every `kubectl drain`, and the weekly kured reboot times out. Without the PDB,
a drain evicts the only instance and the database is down until the node is
back. That is the honest trade-off of a single instance.

An overlay that runs two or more instances must set `enablePDB: true` in the
same patch (the `pdb-multi-replica` convention rule fails either mismatch), so the drain waits for a switchover instead of killing the primary.
It should also set `spec.nodeMaintenanceWindow`
(`inProgress: false, reusePVC: true`) as the default, and flip `inProgress` to
`true` only for planned maintenance on single-node storage, where CNPG then
waits for the node to return and reuses the PVC.

## Prune safety

The `postgres` Namespace and the `Cluster` carry
`kustomize.toolkit.fluxcd.io/prune: disabled`. Removing this base from a Flux
Kustomization leaves the database and its volumes in place; deleting them is a
manual step.

No endpoint, bucket, credential, database password, domain, or personal value is
included. The destination string is an intentionally unusable schema marker
that must be replaced.

## One database and one owner per product

The initial `Cluster.spec.bootstrap.initdb` pair encodes the convention as the
placeholder database `product`, owner `product_owner`, and overlay-owned
`product-db-credentials` Secret. For every subsequent product, stamp
[`components/tenant-database`](../components/tenant-database/README.md), which creates the roles, one `Database`
and the copies of the current logins. A role without login owns the database, and the logins of the
processes cannot change tables. Standalone `DatabaseRole` resources are CNPG's
GitOps-oriented role API; retain policies keep deleting a Kubernetes object from
silently deleting a production role or database. Application migrations still
own schemas and tables.

Two layers keep a product owner out of another product's database and out of
`postgres`. Since 1.31, CNPG revokes `CONNECT` from `PUBLIC` on `postgres`,
`template1`, the initial application database and every database a `Database`
object creates, so only the owner, superusers and the roles granted `CONNECT` can
connect. Grant it to any other role under `permissions.connect` of the `Database`.
CNPG leaves existing and restored databases alone, so one created before 1.31
still admits `PUBLIC`. To close such a database, list a grant for
`cnpg_metrics_exporter` and then a `revoke` for `public` under
`permissions.connect`. To close `postgres`, which a `Database` cannot manage,
first grant `CONNECT` on it to `streaming_replica`, `cnpg_pooler_pgbouncer` and
`cnpg_metrics_exporter` as the superuser.

The second layer is `pg_hba`, which covers databases of every age. CNPG's default
admits every role to every database, so the Cluster adds these `pg_hba` lines ahead
of CNPG's final `host all all all scram-sha-256`:

```text
hostssl samerole +baukit_tenants_cert all cert
host    all      +baukit_tenants_cert all reject
host    samerole +baukit_tenants      all scram-sha-256
host    all      +baukit_tenants      all reject
```

A member of `baukit_tenants` (`tenant-group.yaml`) gets in only where the
database name equals a role it belongs to, and is rejected everywhere else.
That is why the component creates a `NOLOGIN` role named like the database and
lists both it and `baukit_tenants` in the `inRoles` of each login. A login without
`baukit_tenants` falls through to CNPG's default line and reaches every
database that still admits `PUBLIC`, so consumers should check the pair in CI. The same
happens to a certificate login that loses `baukit_tenants_cert`. It can then use a
password, and any role may set its own. Set `login: false` before you take a group away.

The first two lines apply only to members of `baukit_tenants_cert`, the logins of
[`components/tenant-database-certificate`](../components/tenant-database-certificate/README.md).
They need a client certificate over TLS whose common name is the login, and a
password does not help. A superuser is a member only when someone grants it the
group. Every other role skips these lines and logs in as before. In an existing
cluster the lines may arrive before the group role, since a group that does not
exist has no members.

The bootstrap `product_owner`, `keycloak_owner`, `streaming_replica` and the local `postgres`
superuser are not tenants and keep their access. CNPG reloads `pg_hba` without
a restart.

## Password rotation

CNPG generates the passwords of every product that `components/tenant-database` sets up. Each product has two
logins for its processes that take turns, and one for its migrations. CNPG sets a new password for each about every 23 days, 7 days before the old one
expires, and Kyverno copies the login that was rotated into the product's namespace. No one writes these
passwords into Git. The component's README has the schedule, the copy, how to rotate at once and the steps for
offboarding.

A rotation refuses no login. The pods need up to two minutes to read the new login, and the one they use keeps
its password until its own turn, hours or days later. With a single role, PostgreSQL refused new logins for 2
to 71 seconds per rotation in a test, most of it the kubelet's refresh.

Two logins stay static. The bootstrap owner's `product-db-credentials` also creates the cluster and logs
in to the restored one, so an `initdb` and a restore need it before any `DatabaseRole` exists. Keycloak reads
`keycloak-db-credentials` only when it starts. Change either in the overlay.

### Another PostgreSQL

baukit's services need none of this to follow a rotation. They need the login in two files,
`<PREFIX>__DATABASE__CREDENTIALS__USERNAME` and `__PASSWORD`, and something that replaces the files. For a
managed PostgreSQL that is the provider's rotation plus External Secrets Operator, for a self-hosted one
your own job, and outside Kubernetes a process that writes the directory. The app chart takes any Secret
with the keys `username` and `password` in `backing.postgres.passwordSecretRef.name`. Keep the old password
valid until every pod has read the new one, or switch between two roles that take turns. Otherwise new
connections fail in between.

## Restore proof

`ScheduledBackup` sets `immediate: true`, so a fresh cluster gets its first base
backup when the schedule object is created instead of at the next 02:00.

The `postgres-restore-test` CronJob proves that a backup restores with data in it, not only
that a restored cluster turns `Ready`:

1. The `write-sentinel` init container connects to `postgres-cluster-rw` as the
   product owner from `product-db-credentials` (never the superuser) and upserts
   one row into `baukit_restore_sentinel` in the `product` database. The token is
   the UTC time plus the pod name. It first retries `select 1` for up to
   `WAIT_SECONDS` (300), because a new pod's traffic is dropped until kube-router
   programs its IP and CNPG may not have created the role or database yet.
2. The main container creates a plugin `Backup` of `postgres-cluster` and waits
   up to `BACKUP_TIMEOUT_SECONDS` for phase `completed`. Phase `failed` or a
   timeout fails the job.
3. It deletes any prior throwaway cluster, restores the latest backup as
   `postgres-cluster-restore-test` (one instance, no PDB) and waits for `Ready`.
4. A second container, `read-sentinel` (the pinned CNPG Postgres image), reads
   the sentinel back over the network. Once the cluster is `Ready`,
   `restore-test` writes the host `postgres-cluster-restore-test-rw` to the
   shared `emptyDir`. `read-sentinel` queries the row and retries a lost
   connection for up to `WAIT_SECONDS` (300), because CNPG replaces the restored
   pod once after `Ready` to drop the Barman sidecar. The restored cluster carries
   the source's roles, so it logs in as the product owner with the password from
   `product-db-credentials`, which reaches psql through the environment, not the
   command line. It writes the token back to the `emptyDir`, or the reason it
   failed. `restore-test` waits up to `READ_TIMEOUT_SECONDS` (420) for either. A
   failed read, a timeout, a missing row or a different token (an old backup)
   fails the job. Nothing execs into the restored pod, so the Falco rule
   `Baukit exec into protected platform namespace` stays quiet.
5. Then it proves every other database of the restored cluster, from the one
   restore. `write-sentinel` listed the databases, and `read-sentinel` reads each
   one completely with `pg_dump` into `/dev/null`, with up to three attempts.
   `restore-test` gives the product owner's login on the restored cluster
   membership in every role that is not a superuser, because a tenant database
   admits only its own logins. `read-sentinel` waits up to `WAIT_SECONDS` until
   CNPG has granted all of them, and fails without reading a database otherwise.
   The source cluster keeps its grants, and `pg_hba` of the restored one admits
   only the IP of the job's pod.
6. For each database it read, it pushes
   `baukit_restore_test_database_last_success_timestamp_seconds{cluster,database}`.
   A database it could not read keeps its older value and fails the job. Only when
   every database is proven it pushes
   `baukit_restore_test_last_success_timestamp_seconds`.
7. The restored cluster goes at the end of every run. An exit trap deletes it
   after a success, a failure and a `SIGTERM`. It belongs to the job's pod, so
   garbage collection removes it when the pod goes. A killed pod gets one second
   attempt, and each run first deletes what an earlier one left behind.
   `read-sentinel` stops 60 seconds after `restore-test` was killed.
8. Each Backup it creates carries `baukit.dev/restore-test: "true"` and a
   non-controller ownerReference to the Job, whose name and uid come from the
   pod labels `batch.kubernetes.io/job-name` and
   `batch.kubernetes.io/controller-uid` through the downward API. Garbage
   collection removes the Backup when the Job goes, so
   `successfulJobsHistoryLimit: 1`, `failedJobsHistoryLimit: 2` and the Job's
   `ttlSecondsAfterFinished` bound them. Deleting a CNPG Backup object does not
   delete its data in the object store; the ObjectStore `retentionPolicy`
   removes that.

The base leaves the CronJob suspended, because it cannot know the StorageClass. On
one that retains volumes, every run would leave a volume behind.

Each run needs free storage for one volume of the size of `postgres-cluster`, 10 GiB
unless you patched it. On node disks the job wants that much plus the free space
below which the kubelet evicts pods, `RESTORE_DISK_RESERVE_PERCENT` of the disk (5,
and 15 in the baremetal overlay). With less it fails before the backup and logs both
numbers. The restored cluster then stays on the node that the job checked. For
network volumes set `RESTORE_VOLUME_ON_NODE_DISK` to `"false"`. Nothing checks the
quota of the provider, and the log names the volume size when the restored cluster
does not turn `Ready` within 30 minutes. A run also takes 512 MiB of memory for the
restored cluster and 512 MiB for the job, and reading every database may take up to
`CHECK_TIMEOUT_SECONDS` (3000).

On a full node the run waits instead of evicting a pod, and a platform service that
needs room can evict it halfway. Neither counts as a proof, because the job pushes a
metric only after it read the data. An evicted job pod gets its second attempt, and
CNPG recreates an evicted pod of the restored cluster. The job fails, and
`KubeJobFailed` fires, when a second job pod is evicted, when the restored cluster is
not `Ready` within 30 minutes, or when the run takes more than 2 hours, waiting
included. Start it by hand then, since the schedule runs it only once a month.

A small Pushgateway retains the metric in an `emptyDir` across container
restarts; losing the pod intentionally makes the metric absent and therefore
alerts until the proof runs again. The `ServiceMonitor` exposes it to the
kube-prometheus-stack base, and `BaukitPostgresRestoreTestStale` in the platform
pack (`deploy/observability-platform/alerts/cnpg.rules.yml`) fires when the
metric is older than 35 days, or absent once the CronJob itself is older than 35 days.
`BaukitPostgresDatabaseRestoreUnproven` does the same per CNPG `Database` in namespace
`postgres`, with the age of the `Database` object from kube-state-metrics. The platform e2e suite
`deploy/platform/e2e/tests/backup-restore` runs the same round trip on a
throwaway cluster, deletes it and restores it. `restore-test-cronjob` runs this
CronJob once, in parallel with it.

If a product patches the initial database name away from `product`, patch the
`PGDATABASE` env of `write-sentinel` and `read-sentinel` as well.

The CronJob's Role can create, get, list and watch CNPG clusters, create and get
backups, but patch and delete only `postgres-cluster-restore-test`. It cannot
read or exec into pods, and it cannot change or delete the production
`postgres-cluster`. Renaming the throwaway cluster means patching the Role's
`resourceNames` too. NetworkPolicy `allow-postgres-instances` already admits
`app.kubernetes.io/name: postgres-restore-test` pods to every instance on 5432,
the restored one included.

The CronJob image matches the pinned k3s/Kubernetes version. If cluster and
ObjectStore names are patched, patch the recovery manifest embedded in the
CronJob script as well.

## Off-node backups for the local overlay

Today the local overlay writes WAL and base backups to the in-cluster rustfs in
`postgres` (`s3://baukit-local/postgres`). Its PVC sits on k3s `local-path`
storage inside the k3d node container, the same place as the database PVC.
`k3d cluster delete` or a broken node container takes the database and every
backup with it.

To keep backups when the node goes away, run a second object store on the host,
on a host directory, and point the ObjectStore at it. The k3d network is
`k3d-<cluster>`; the default local cluster is `baukit-local`.

```bash
cluster=baukit-local
backup_dir="$HOME/.local/share/baukit-backups"
mkdir -p "$backup_dir" && sudo chown 10001:10001 "$backup_dir"
key="$(kubectl -n postgres get secret postgres-backup-credentials -o jsonpath='{.data.ACCESS_KEY_ID}' | base64 -d)"
secret="$(kubectl -n postgres get secret postgres-backup-credentials -o jsonpath='{.data.ACCESS_SECRET_KEY}' | base64 -d)"
docker run -d --name baukit-backup-store --restart unless-stopped \
  --network "k3d-$cluster" -v "$backup_dir:/data" \
  -e RUSTFS_ACCESS_KEY="$key" -e RUSTFS_SECRET_KEY="$secret" -e RUSTFS_REGION=us-east-1 \
  "$(kubectl -n postgres get deploy rustfs -o jsonpath='{.spec.template.spec.containers[0].image}')"
store_ip="$(docker inspect -f "{{(index .NetworkSettings.Networks \"k3d-$cluster\").IPAddress}}" baukit-backup-store)"
docker run --rm --network "k3d-$cluster" -e AWS_ACCESS_KEY_ID="$key" -e AWS_SECRET_ACCESS_KEY="$secret" \
  -e AWS_DEFAULT_REGION=us-east-1 \
  "$(kubectl -n postgres get job rustfs-create-bucket -o jsonpath='{.spec.template.spec.containers[0].image}')" \
  --endpoint-url "http://$store_ip:9000" s3api create-bucket --bucket baukit-backups
```

Then patch the local postgres component: set the ObjectStore
`destinationPath` to `s3://baukit-backups/postgres` and `endpointURL` to
`http://<store_ip>:9000`, and add a NetworkPolicy that lets
`cnpg.io/podRole: instance` pods egress to `<store_ip>/32` on TCP 9000. The
container keeps its address only while it stays on the network, so give it a
fixed one with `docker network connect --ip` if the cluster is recreated often.
After the switch, check `kubectl -n postgres get backup` for a `completed`
backup and `ls "$backup_dir"` for the `postgres/postgres-cluster` prefix.

A host bind mount into the in-cluster rustfs works too: create the cluster with
`k3d cluster create ... --volume "$backup_dir:/var/lib/baukit-backups@server:0"`
and bind the `rustfs` PVC to a static `hostPath` PersistentVolume on
`/var/lib/baukit-backups`. It needs the cluster to be recreated, so the second
store above is the cheaper change.
