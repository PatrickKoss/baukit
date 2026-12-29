# BaukitAuditChainBroken

## Meaning

The daily maintenance run walked the three audit chains of every tenant and at least one did not link up:
`audit_chain_broken_tenants`, the number of tenants with a broken chain, is above zero in the
newest pass of the last 50 hours. An entry was edited, removed or reordered after it was written, or a head no longer matches the last entry. The database triggers stop the
application role from doing this, so a break means someone with owner rights, a restore, or a manual fix changed
`baukit_audit_entries` or `baukit_audit_heads`.

## Impact

The audit log is evidence for ISO 27001, SOC 2 and PCI audits. While a chain is broken, nobody can
show that the entries after the break are what the application wrote. Treat it as a security
incident until you know the cause.

## First checks

The alert's own signal first:

```promql triage id=broken-tenants expect="> 0"
max(last_over_time(audit_chain_broken_tenants{service="<service>", environment="<environment>"}[50h]))
```

Each worker keeps the result of its own last pass, so two workers can disagree. The pass with the newest time
counts:

```promql
sort_desc(last_over_time(audit_chain_last_verified_timestamp_seconds{service="<service>", environment="<environment>"}[50h]))
```

Do not run retention or fix rows before you have a copy. Take a snapshot of the two tables first:

```sql
CREATE TABLE audit_incident_entries AS SELECT * FROM baukit_audit_entries;
CREATE TABLE audit_incident_heads AS SELECT * FROM baukit_audit_heads;
```

A product without a worker has no metric. Its maintenance Job fails instead, with the same log line in the
output of the `purge` pod, and it fails every day until the chain verifies.

The log line `audit chain broken` of the worker or the `purge` pod names the chain (`main`, `consent` or `billing`),
the first entry that fails and why (`expected seq`, `prev_hash`, `hash`, `payload`, `head`). The tenant id is logged
at `debug` only. To find the tenant, rerun verification with `debug` logging, or check the sequence of each chain for
gaps. `tenant_id` holds the tenant for the main chain, and the tenant followed by `#consent` or `#billing` for the
other two:

```sql
SELECT tenant_id, seq, lag(seq) OVER (PARTITION BY tenant_id ORDER BY seq) AS previous
FROM baukit_audit_entries
ORDER BY tenant_id, seq;
```

Who changed the tables, from the PostgreSQL log or pgaudit if it runs, and whether a restore ran:

```promql
max by (namespace) (time() - cnpg_collector_last_available_backup_timestamp)
```

Whether the triggers are still there:

```sql
SELECT tgname, tgenabled FROM pg_trigger
WHERE tgrelid IN ('baukit_audit_entries'::regclass, 'baukit_audit_heads'::regclass)
  AND NOT tgisinternal;
```

## Fix

- A trigger is missing or disabled (`tgenabled = 'D'`): re-enable it, then find out who disabled it.
- A restore from a backup older than the head: the head and the entries disagree. Keep the
  snapshot as evidence, record the restore in the incident log, and leave the chain as it is. Do
  not rewrite hashes to make it verify again; that would destroy the evidence the chain exists for.
- An unexplained change: escalate to the security owner and follow the incident runbook.

The alert stops once a later verification pass reads every chain and finds none broken, in any worker. A restart
of the worker does not stop it. It also stops when no pass sets a result for 50 hours and the worker that saw the
break is gone, so check the time of the newest pass before you call it resolved. Workers on a baukit version before
0.54.0 send no time. While such a worker runs, its own count fires the alert. Record every
firing and its cause in the incident log.

## Escalation

Page the security owner at once, and the product owner with them. Treat a chain that broke without a
known restore as possible tampering and open an incident under `docs/incident-response.md`.
