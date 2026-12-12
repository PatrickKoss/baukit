# BaukitCnpgLongTransaction

## Meaning

A transaction in a database has been open for more than 30 minutes, held for 5 minutes. The value
comes from `cnpg_backends_max_tx_duration_seconds`.

## Impact

Vacuum cannot remove rows the transaction may still see, so tables and indexes bloat and the
transaction ID age grows. Locks it holds block other sessions.

## First checks

The alert's own signal first:

```promql triage id=oldest-transaction expect="> 1800"
max by (namespace, pod, datname) (cnpg_backends_max_tx_duration_seconds)
```

```bash
kubectl -n <namespace> exec <pod> -c postgres -- psql -c \
  "select pid, usename, application_name, state, now() - xact_start as age, left(query, 120) from pg_stat_activity where xact_start is not null order by xact_start limit 5"
```

```promql
cnpg_backends_max_tx_duration_seconds{pod="<pod>", datname="<datname>"}
```

## Fix

- `idle in transaction`: the client leaked a transaction. End it with `select pg_terminate_backend(<pid>)`
  and fix the code. `idle_in_transaction_session_timeout` on the role stops a repeat.
- A long report or migration: let it finish if it is expected, or move it to a replica.

## Escalation

Tell the owning product team. Page the platform owner when `BaukitCnpgXidAgeHigh` fires as well.
