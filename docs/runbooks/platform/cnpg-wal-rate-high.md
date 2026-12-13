# BaukitCnpgWalRateHigh

## Meaning

A CNPG instance has written more than 512 MiB of WAL per hour over the last 6 hours, and still does an
hour later. The number is the growth of `cnpg_collector_wal_bytes`, which is `wal_bytes` of
`pg_stat_wal`, before compression.

## Impact

The instance archives every WAL file and keeps it until the retention of the base backups ends. At
512 MiB an hour that is 12 GiB a day before compression. The backup bucket grows at that rate, and so
does every copy of it. Nothing is lost until a store is full, and then archiving stops.

## First checks

The alert's own signal first:

```promql triage id=wal-bytes-per-hour expect="> 536870912"
sum by (namespace, pod) (increase(cnpg_collector_wal_bytes[6h])) / 6
```

Find out how much of the WAL is full page images. PostgreSQL writes one for each page it changes for
the first time after a checkpoint:

```promql
increase(cnpg_collector_wal_fpi{pod="<pod>"}[6h]) / increase(cnpg_collector_wal_records{pod="<pod>"}[6h])
```

```bash
kubectl -n <namespace> exec <pod> -c postgres -- psql -c \
  "select name, setting, unit from pg_settings where name in ('wal_compression', 'checkpoint_timeout', 'max_wal_size')"
kubectl -n <namespace> exec <pod> -c postgres -- psql -c \
  "select num_timed, num_requested, stats_reset from pg_stat_checkpointer"
kubectl -n <namespace> exec <pod> -c postgres -- psql -c \
  "select datname, xact_commit, tup_inserted, tup_updated, tup_deleted from pg_stat_database order by xact_commit desc"
```

## Fix

- Many full page images: set `wal_compression` and a longer `checkpoint_timeout` in the Cluster's
  `postgresql.parameters`. "WAL volume" in `deploy/platform/postgres-cluster/README.md` has the values
  and what they cost.
- `num_requested` grows faster than `num_timed`: `max_wal_size` forces checkpoints early. Raise it as
  far as the volume allows.
- One database writes most of it: look for a job that updates the same rows again and again.
- The load is real: size the backup bucket for it, or shorten `retentionPolicy` of the ObjectStore.

## Escalation

Tell the platform owner when the backup bucket or a copy of it fills within a week at this rate.
