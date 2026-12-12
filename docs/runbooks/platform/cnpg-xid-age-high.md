# BaukitCnpgXidAgeHigh

## Meaning

The oldest unfrozen transaction ID of a database is more than 1 billion transactions old, read from
`cnpg_pg_database_xid_age`. Autovacuum normally freezes rows long before that.

## Impact

None yet. PostgreSQL refuses writes near 2.1 billion to prevent transaction ID wraparound, and
`BaukitCnpgXidWraparoundImminent` fires at 1.5 billion.

## First checks

The alert's own signal first:

```promql triage id=xid-age expect="> 1e9"
max by (namespace, pod, datname) (cnpg_pg_database_xid_age)
```

```bash
kubectl -n <namespace> exec <pod> -c postgres -- psql -d <datname> -c \
  "select relname, age(relfrozenxid) from pg_class where relkind in ('r','t','m') order by 2 desc limit 10"
kubectl -n <namespace> exec <pod> -c postgres -- psql -c \
  "select pid, state, xact_start, backend_xmin from pg_stat_activity where backend_xmin is not null order by age(backend_xmin) desc limit 5"
kubectl -n <namespace> exec <pod> -c postgres -- psql -c "select * from pg_prepared_xacts"
```

```promql
cnpg_pg_database_xid_age{pod="<pod>"}
cnpg_backends_max_tx_duration_seconds{pod="<pod>"}
```

## Fix

- A long transaction, an old prepared transaction or an inactive replication slot holds back the
  freeze horizon: end it (`cnpg-long-transaction`), roll back the prepared transaction, or drop the slot.
- Autovacuum cannot keep up: run `VACUUM (FREEZE, VERBOSE)` on the oldest tables in a quiet hour.

## Escalation

Tell the platform owner the same day.
