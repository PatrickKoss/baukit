# BaukitCnpgVolumeFilling

## Meaning

A CNPG data or WAL volume is more than 80% full.

On a storage class that enforces capacity, the alert reads the kubelet volume stats. local-path and
OpenEBS hostpath volumes are directories on the node filesystem, so the kubelet reports the host disk
there. For those classes the alert compares the database size plus WAL of the instance with the sum
of its PVC requests instead, and the node filesystem alerts cover the host disk.

## Impact

PostgreSQL stops when the data volume fills and cannot write WAL when the WAL volume fills. Both mean
an outage.

## First checks

The alert's own signal first:

```promql triage id=volume-usage expect="> 0.8"
max by (namespace, persistentvolumeclaim) (
  kubelet_volume_stats_used_bytes{namespace="<namespace>"} / kubelet_volume_stats_capacity_bytes{namespace="<namespace>"}
)
```

```bash
kubectl -n <namespace> get pvc <pod> <pod>-wal
kubectl -n <namespace> exec <pod> -c postgres -- du -sh /var/lib/postgresql/data/pgdata/pg_wal
kubectl -n <namespace> exec <pod> -c postgres -- psql -c \
  "select datname, pg_size_pretty(pg_database_size(datname)) from pg_database"
```

```promql
kubelet_volume_stats_used_bytes{persistentvolumeclaim="<persistentvolumeclaim>"} / kubelet_volume_stats_capacity_bytes{persistentvolumeclaim="<persistentvolumeclaim>"}
predict_linear(kubelet_volume_stats_used_bytes{persistentvolumeclaim="<persistentvolumeclaim>"}[6h], 86400)
sum by (pod) (cnpg_pg_database_size_bytes{pod="<pod>"}) + on (pod) max by (pod) (cnpg_collector_pg_wal{pod="<pod>", value="size"})
kube_persistentvolumeclaim_resource_requests_storage_bytes{persistentvolumeclaim=~"<pod>(-wal)?"}
```

## Fix

- WAL grows because archiving fails: fix that first (`cnpg-wal-archiving-failing`).
- A replication slot holds WAL: drop the inactive slot.
- Real data growth: raise `storage.size` (or `walStorage.size`) in the Cluster spec in Git. CNPG resizes
  the PVCs when the storage class allows expansion.

## Escalation

Page the platform owner above 90% or when `predict_linear` shows a full volume within a day.
