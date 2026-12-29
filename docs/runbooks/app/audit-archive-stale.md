# BaukitAuditArchiveStale

## Meaning

The worker has the daily job `audit.archive`, and no run succeeded in the last 50 hours. The worker has had the job for
at least that long. The alert covers a job that never started as well as one that fails every time. A product without an
archive does not have the job, so the alert stays quiet there.

## Impact

Nothing is lost yet. Due entries stay in the database, objects past their retention stay in the store, and nobody
verifies the archive. `BaukitAuditArchiveBroken` and `BaukitAuditArchiveOverdue` read values that only a run writes, so
they can be quiet although the archive has a problem.

## First checks

The runs of the last two days by outcome. An answer with zeros only means that nobody starts the run:

```promql triage id=archive-job-runs expect="== 0"
sum by (outcome) (increase(worker_job_runs_total{service="<service>", environment="<environment>", job_kind="audit.archive"}[50h]))
```

The jobs behind it:

```sql
SELECT status, attempts, run_after, failure_reason, last_error
FROM job_outbox WHERE job_type = 'audit.archive' ORDER BY created_at DESC LIMIT 5;
```

## Fix

- `job_outbox` has no row for the job: the worker does not enqueue it. The worker must call `enqueue_initial` for the
  archive job at startup and pass its recurring job to the runner. Restart the worker after the fix.
- The row is `pending` with a `run_after` in the past: the worker does not claim jobs. Follow
  [BaukitWorkerQueueOldestAgeHigh](worker-queue-oldest-age-high.md).
- `last_error` is `audit_archive_failed`: the log of the worker has the cause. Follow the fixes of
  [BaukitAuditArchiveOverdue](audit-archive-overdue.md).
- `last_error` is `audit_archive_refused`: follow [BaukitAuditArchiveRefused](audit-archive-refused.md).
- `last_error` is `archive_cancelled`, or the attempts end without an outcome: the worker stops during the run. Look for
  restarts, and give the pod more time to stop.

The alert stops after the next run that succeeds. To turn the archive off on purpose, remove the job from the worker. The
alert then resolves within about an hour.

## Escalation

Product team. Page the platform team when the store or the database refuses the job.
