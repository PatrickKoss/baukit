# BaukitCnpgWalLarge

## Meaning

`pg_wal` of a CNPG instance holds more than 30% of the volume that stores it for 15 minutes. With a
separate WAL volume that is the `<pod>-wal` PVC request, otherwise the data PVC request. The size
comes from `cnpg_collector_pg_wal{value="size"}`.

## Impact

PostgreSQL keeps WAL it cannot archive or that a replication slot still needs. It keeps growing
until the volume fills and PostgreSQL stops.

## First checks

The alert's own signal first:

```promql triage id=wal-bytes expect="> 0"
max by (namespace, pod) (cnpg_collector_pg_wal{value="size"})
```

```bash
kubectl -n <namespace> exec <pod> -c postgres -- psql -c \
  "select slot_name, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) from pg_replication_slots"
kubectl -n <namespace> exec <pod> -c postgres -- psql -c "select * from pg_stat_archiver"
```

```promql
cnpg_collector_pg_wal{pod="<pod>"}
cnpg_collector_pg_wal_archive_status{pod="<pod>"}
increase(cnpg_pg_stat_archiver_failed_count{pod="<pod>"}[1h])
```

## Fix

- Archiving fails: follow `cnpg-wal-archiving-failing`. WAL drains once the archiver catches up.
- An inactive replication slot holds WAL: drop it with `select pg_drop_replication_slot('<slot>')`.
- A high `wal_keep_size` or `max_wal_size`: lower it in the Cluster's `postgresql.parameters`.

## Escalation

Page the platform owner when WAL keeps growing after archiving works again.
