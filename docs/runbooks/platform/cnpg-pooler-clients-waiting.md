# BaukitCnpgPoolerClientsWaiting

## Meaning

Clients of a CNPG PgBouncer pooler have waited for a server connection for 5 minutes, read from
`cnpg_pgbouncer_pools_cl_waiting`. All server connections of the pool are busy.

## Impact

Queries queue in PgBouncer. Requests slow down, and the pooler's `query_timeout` or the client's
timeout ends them with errors.

## First checks

The alert's own signal first:

```promql triage id=waiting-clients expect="> 0"
max by (namespace, pod, database) (cnpg_pgbouncer_pools_cl_waiting)
```

```promql
cnpg_pgbouncer_pools_cl_waiting{pod="<pod>"}
cnpg_pgbouncer_pools_cl_active{pod="<pod>"}
cnpg_pgbouncer_pools_sv_active{pod="<pod>"}
cnpg_backends_max_tx_duration_seconds
```

```bash
kubectl -n <namespace> get pooler -o yaml | grep -A12 parameters
```

## Fix

- Slow or long transactions hold the server connections: find them (`cnpg-long-transaction`).
- The load grew: raise `default_pool_size` and `max_db_connections` in the Pooler spec in Git, while
  the sum stays below `max_connections` of the cluster.

## Escalation

Page the platform owner when requests fail.
