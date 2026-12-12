# BaukitCnpgVolumeFull

## Meaning

A CNPG data or WAL volume has been more than 90% full for 5 minutes. The alert selects the volumes of
pods that a CNPG `Cluster` owns, so it keeps working when the instance's metrics exporter is down. On
local-path and OpenEBS hostpath volumes it compares the database size plus WAL with the PVC request,
as `cnpg-volume-filling` does.

## Impact

PostgreSQL stops when the data volume fills and cannot write WAL when the WAL volume fills. The
outage is minutes away.

## First checks

The alert's own signal first:

```promql triage id=volume-usage expect="> 0.9"
max by (namespace, persistentvolumeclaim) (kubelet_volume_stats_used_bytes / kubelet_volume_stats_capacity_bytes)
```

```bash
kubectl -n <namespace> get pvc <pod> <pod>-wal
kubectl -n <namespace> exec <pod> -c postgres -- df -h /var/lib/postgresql/data
kubectl -n <namespace> exec <pod> -c postgres -- du -sh /var/lib/postgresql/data/pgdata/pg_wal
```

```promql
kubelet_volume_stats_used_bytes{persistentvolumeclaim="<persistentvolumeclaim>"} / kubelet_volume_stats_capacity_bytes{persistentvolumeclaim="<persistentvolumeclaim>"}
cnpg_collector_pg_wal{pod="<pod>", value="size"}
```

## Fix

- WAL grows because archiving fails: fix that first (`cnpg-wal-archiving-failing`).
- Raise `storage.size` (or `walStorage.size`) in the Cluster spec in Git. CNPG resizes the PVCs when
  the storage class allows expansion. Otherwise follow `cnpg-volume-filling`.

## Escalation

Page the platform owner now. If the volume cannot grow within the hour, stop the writers that fill it.
