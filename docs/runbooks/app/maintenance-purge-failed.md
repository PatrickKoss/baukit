# BaukitMaintenancePurgeFailed

`BaukitMaintenanceCronJobFailed` uses this runbook too.

## Meaning

A purge of the daily maintenance run failed, and no retry has succeeded.

- `BaukitMaintenancePurgeFailed` is for a product with a worker and names the table. Its last
  failure is at most 26 hours old and newer than its last success.
- `BaukitMaintenanceCronJobFailed` is for a product whose chart sets `maintenance.enabled`. The last run of
  the CronJob ended without a success. It names no table, because Prometheus does not scrape the CronJob.

The other purges of the run still ran.

## Impact

Expired rows of the failing table stay in the database until a run succeeds.

## First checks

With a worker, the failing tables:

```promql triage id=failed-purges expect="> 0"
sum by (table) (max_over_time(maintenance_purges_total{service="<service>", environment="<environment>", outcome="failed"}[25h]))
```

With a CronJob, the log of the last run has one line per table. Kubernetes deletes a finished Job after a
day:

```bash
kubectl -n <namespace> get jobs --sort-by=.metadata.creationTimestamp
kubectl -n <namespace> logs job/<job>
```

The Job keeps the reason when the run hit its time limit:

```bash
kubectl -n <namespace> describe job <job>
```

## Fix

- A foreign key or a trigger refuses the delete: a migration added a reference to the table. Purge the
  referencing rows first, or let the reference cascade.
- The database role may not delete from the table: grant it in a migration.
- A timeout or `DeadlineExceeded`: the backlog is larger than one run can delete. Each batch is committed,
  so the next run continues. Start more runs until one succeeds, and look for a missing index on the expiry
  column.
- The log says `audit chain broken`: audit entries changed after they were written. Follow
  [the audit chain runbook](audit-chain-broken.md) before anything else. Every run fails until the chain verifies.
- The database was down: the next run repeats the purge.

The alert resolves after the next success. A worker runs the job at the next UTC midnight. Start a run of
the CronJob with `kubectl -n <namespace> create job --from=cronjob/<cronjob> maintenance-manual`.

## Escalation

Product team. Include whoever answers for data protection when rows are past a promised retention.
