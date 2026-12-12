# BaukitCnpgDeadlocks

## Meaning

PostgreSQL aborted more than 5 transactions in a database to break deadlocks in the last 15 minutes,
counted by `cnpg_pg_stat_database_deadlocks`.

## Impact

Each deadlock fails one transaction with `ERROR: deadlock detected`. Clients that retry recover; the
rest return errors to users.

## First checks

The alert's own signal first:

```promql triage id=deadlocks-15m expect="> 5"
sum by (namespace, pod, datname) (increase(cnpg_pg_stat_database_deadlocks[15m]))
```

```bash
kubectl -n <namespace> logs <pod> -c postgres | grep -A8 'deadlock detected' | tail -40
```

```promql
increase(cnpg_pg_stat_database_deadlocks{pod="<pod>", datname="<datname>"}[15m])
```

The log shows the two statements and the locks each waited on.

## Fix

- Make the code take locks in one order, for example by sorting the ids it updates.
- Keep transactions short, and take the strongest lock first (`select ... for update`).
- Retry the transaction on SQLSTATE `40P01`.

## Escalation

Tell the owning product team. Deadlocks are a product bug, not a platform fault.
