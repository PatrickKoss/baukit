# BaukitCnpgVolumeFullIn24h

## Meaning

A CNPG volume is more than half full, and `predict_linear` over the last 6 hours of free space
reaches zero within 24 hours. The condition held for 30 minutes. local-path and OpenEBS hostpath
volumes are left out, because the kubelet reports the host disk for them.

## Impact

At the current growth PostgreSQL runs out of space within a day and stops.

## First checks

The alert's own signal first:

```promql triage id=available-in-24h expect="< 0"
min by (namespace, persistentvolumeclaim) (predict_linear(kubelet_volume_stats_available_bytes[6h], 86400))
```

```promql
predict_linear(kubelet_volume_stats_available_bytes{persistentvolumeclaim="<persistentvolumeclaim>"}[6h], 86400)
deriv(kubelet_volume_stats_used_bytes{persistentvolumeclaim="<persistentvolumeclaim>"}[6h])
cnpg_collector_pg_wal{pod="<pod>", value="size"}
sum by (datname) (cnpg_pg_database_size_bytes{pod="<pod>"})
```

```bash
kubectl -n <namespace> exec <pod> -c postgres -- psql -c \
  "select slot_name, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) from pg_replication_slots"
```

## Fix

- WAL drives the growth: see `cnpg-wal-large`.
- A job or import writes in bulk: pause it until the volume is larger.
- Steady data growth: raise `storage.size` in the Cluster spec in Git.

## Escalation

Page the platform owner if the volume cannot grow before the predicted fill time.
