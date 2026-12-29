# Disaster recovery

This runbook covers losing the `{{ context.app_name }}` PostgreSQL database: the primary instance, its
volume, or the whole cluster. The recovery objectives are in `baukit.toml`:

```toml
[continuity]
rto = "4h"   # longest outage we accept
rpo = "15m"  # longest window of committed writes we accept to lose
```

Change them there when the business agrees to different numbers, and keep this page in step.

## Meaning

The dedicated database of `{{ context.app_name }}` is down or has lost data, and CNPG did not bring it
back on its own. `BaukitCnpgInstanceNotReady`, `BaukitCnpgWalArchivingFailing` or
`BaukitCnpgBackupStale` usually fire first.

## Impact

Every API call that reads or writes the database fails, so the product is down for all users.
Writes committed after the last archived WAL segment are lost once you restore.

## What can fail

| Failure | What happens without anyone acting | Section |
|---|---|---|
| The primary pod dies or its node restarts | CNPG recreates the instance on the same volume, or promotes a standby when the cluster runs two or more instances | [Failover](#failover) |
| The volume is lost or the data is corrupt | The instance does not come back | [Restore from backup](#restore-from-backup) |
| The cluster object or its namespace is deleted | Nothing; `kustomize.toolkit.fluxcd.io/prune: disabled` keeps Flux from doing it, so a person did | [Restore from backup](#restore-from-backup) |
| The object store is lost | The database keeps running, but WAL archiving fails and `BaukitCnpgWalArchivingFailing` fires | Point the ObjectStore at a new bucket, then take a new base backup |

## Escalation

The on-call engineer declares it when the database is down longer than the failover window
(5 minutes) or data is missing. They write down the declaration time, because the RTO counts from
the first alert, not from the declaration. Restoring, deleting a PVC or switching the product to a
restored cluster needs the product owner's approval. When customer data is lost or exposed,
`docs/incident-response.md` lists the reports that are due.

## Where the database runs

Each environment's `deploy/gitops/<environment>/kustomization.yaml` picks the mode:

- **Shared** (the default): a database and role on the platform cluster `postgres/postgres-cluster`.
  The platform backs it up and the platform owner restores it. Follow "Restore proof" and the
  restore steps in the platform's `deploy/platform/postgres-cluster/README.md`, then continue with
  [Verify](#verify).
- **Dedicated** (`backing/postgres-dedicated`): the CNPG `Cluster` `{{ context.app_name }}-postgres`
  in the namespace `{{ context.app_name }}-<environment>`, backed up to the ObjectStore
  `{{ context.app_name }}-postgres-backups`. The rest of this page covers this mode.

Set the shell up once:

```sh
ns={{ context.app_name }}-production
cluster={{ context.app_name }}-postgres
```

## First checks

Instances whose metrics exporter is down (`0` means the instance is not serving):

```promql triage id=cnpg-instance-up expect="== 0"
min by (pod) (cnpg_collector_up{namespace="<namespace>"})
```

```sh
kubectl -n "$ns" get cluster.postgresql.cnpg.io "$cluster"
kubectl -n "$ns" get cluster.postgresql.cnpg.io "$cluster" -o jsonpath='{.status.currentPrimary}{"\n"}'
kubectl -n "$ns" get pods -l cnpg.io/cluster="$cluster" -o wide
kubectl -n "$ns" get backups.postgresql.cnpg.io --sort-by=.metadata.creationTimestamp
```

The last `completed` backup and a working WAL archive bound the data you can get back. The
`BaukitCnpgBackupStale` and `BaukitCnpgWalArchiveStale` alerts fire when either falls behind.

## Fix

Wait for a failover when the volume is intact, restore from a backup when it is not, verify, then
record what was achieved.

### Failover

With one instance, CNPG recreates a deleted or crashed primary pod on its PVC. The API reconnects
on its own, because every connection goes to the `$cluster-rw` Service. The platform e2e suite
`postgres-failover` deletes the primary and measures this. The Cluster sets
`smartShutdownTimeout: 0`, so the old primary skips the smart shutdown, which would refuse new
connections until every pooled session ends, and goes straight to a fast shutdown that rolls back
open transactions. Callers retry those; committed transactions survive. Wait for the new instance:

```sh
kubectl -n "$ns" wait cluster.postgresql.cnpg.io/"$cluster" --for=condition=Ready --timeout=10m
```

With two or more instances, CNPG promotes a standby and moves `$cluster-rw` to it. With synchronous
replication (`method: any`, `number: 1`) the promoted standby has every acknowledged commit, so the
data-loss window is zero.

When the cluster does not turn `Ready` within 10 minutes, or the logs show corruption, restore.

### Restore from backup

Never delete the broken cluster's PVCs before the restore is verified. Restore into a new cluster
next to it, as the platform restore proof does:

```sh
kubectl apply -f - <<EOF
apiVersion: postgresql.cnpg.io/v1
kind: Cluster
metadata:
  name: $cluster-restored
  namespace: $ns
  labels:
    app.kubernetes.io/part-of: {{ context.app_name }}
    baukit.dev/product: {{ context.app_name }}
spec:
  instances: 1
  enablePDB: false
  imageName: $(kubectl -n "$ns" get cluster.postgresql.cnpg.io "$cluster" -o jsonpath='{.spec.imageName}')
  enableSuperuserAccess: false
  inheritedMetadata:
    labels:
      app.kubernetes.io/part-of: {{ context.app_name }}
      baukit.dev/product: {{ context.app_name }}
      baukit.dev/process: postgres
  bootstrap:
    recovery:
      source: origin
      database: app
      owner: app
  externalClusters:
    - name: origin
      plugin:
        name: barman-cloud.cloudnative-pg.io
        parameters:
          barmanObjectName: {{ context.app_name }}-postgres-backups
          serverName: $cluster
  storage:
    size: 5Gi
EOF
kubectl -n "$ns" wait cluster.postgresql.cnpg.io/"$cluster-restored" --for=condition=Ready --timeout=30m
```

CNPG replays the latest base backup and every archived WAL segment after it. To stop before a bad
write instead, add `recoveryTarget: {targetTime: "<RFC 3339 time>"}` under `bootstrap.recovery`.

The restored cluster does not archive WAL yet. The network policy `{{ context.app_name }}-postgres`
selects pods by `cnpg.io/cluster`, so copy it with the new cluster name before the API connects.

When the product archives its audit log, stop the old API and worker for good before the worker of the restored
database starts, and follow "After a restore" in the runbook of `BaukitAuditArchiveRefused`. The archive belongs to one
database. The restored one waits 36 hours before it writes there, and it is refused when the old one went on after the backup.
Repeat every erasure that was confirmed after the time of the backup, with or without an archive.

Switch the product over once [Verify](#verify) passes. The restored cluster has the roles and passwords of
the old one. Put the host `$cluster-restored-rw` into the key `uri` of `backing/postgres-dedicated/app-login.enc.yaml`,
set `backing.postgres.dedicated.clusterName` to `$cluster-restored` for the migrate Job, commit both in
`deploy/gitops/<environment>`, and let Flux roll the API out. Then rename the resources in
`backing/postgres-dedicated/postgres.yaml` to the restored cluster, add its `plugins` entry with a new
`serverName` so its archive does not mix with the old one, and delete the broken cluster.

### Verify

On the restored cluster:

```sh
primary=$(kubectl -n "$ns" get cluster.postgresql.cnpg.io "$cluster-restored" -o jsonpath='{.status.currentPrimary}')
kubectl -n "$ns" exec "$primary" -c postgres -- psql -d app -XtAc 'select pg_last_xact_replay_timestamp()'
kubectl -n "$ns" exec "$primary" -c postgres -- psql -d app -XtAc 'select count(*) from _sqlx_migrations'
```

The first query prints the commit time of the last transaction the restore replayed. The second
shows that the migrated schema is there. After the switch, the API's readiness probe passes and
`http_requests_total` shows 2xx traffic again.

### Record what was achieved

Write one entry per drill or incident into the incident record:

| Field | Value |
|---|---|
| Failure detected | time of the first alert |
| Service restored | time the API served 2xx again |
| RTO achieved | restored minus detected |
| Last write before the failure | the newest committed write the team knows of, from logs or the client |
| Last write after the restore | `pg_last_xact_replay_timestamp()` above |
| RPO achieved | last write before minus last write after, or 0 when nothing was lost |
| Targets met | both achieved values against `[continuity]` in `baukit.toml` |

A miss is a finding: open an issue with the cause and the change that brings the next drill back
under the target. The platform e2e suites `postgres-failover` and `backup-restore` write the same
fields as a JSON record (`fixtures/continuity/result-v1.schema.json` in baukit) and fail when a value
exceeds its target.
