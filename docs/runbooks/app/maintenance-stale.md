# BaukitMaintenanceStale

`BaukitMaintenanceCronJobStale` uses this runbook too.

## Meaning

The daily maintenance run deletes expired rows. It has not succeeded for about two days.

- `BaukitMaintenanceStale` is for a product with a worker. The worker has the job `retention.purge`, and
  no run succeeded in 50 hours. The worker has had the job for at least that long.
- `BaukitMaintenanceCronJobStale` is for a product whose chart sets `maintenance.enabled`. The last success
  of the CronJob, or its creation, is older than two schedules plus two hours. A suspended CronJob does
  not count.

## Impact

Expired sessions, tokens, jobs and other rows stay in the database past their retention. Tables grow, and
personal data is kept longer than the product promises.

## First checks

With a worker, the runs of the last two days by outcome. An answer with zeros only means that nobody starts
the run:

```promql triage id=maintenance-runs expect="== 0"
sum by (outcome) (increase(worker_job_runs_total{service="<service>", environment="<environment>", job_kind="retention.purge"}[50h]))
```

The jobs behind it:

```sql
SELECT status, attempts, run_after, failure_reason, last_error
FROM job_outbox WHERE job_type = 'retention.purge' ORDER BY created_at DESC LIMIT 5;
```

With a CronJob, the hours since its last success:

```promql
(time() - kube_cronjob_status_last_successful_time{namespace="<namespace>", cronjob=~".+-maintenance"}) / 3600
```

Why it did not start or finish:

```bash
kubectl -n <namespace> describe cronjob <cronjob>
kubectl -n <namespace> get jobs,pods --sort-by=.metadata.creationTimestamp
```

## Fix

- `job_outbox` has no row for the job: the worker does not enqueue it. `worker.rs` must call
  `enqueue_initial` for the maintenance job at startup and pass its recurring job to the runner. Restart the
  worker after the fix.
- The row is `pending` with a `run_after` in the past: the worker does not claim jobs. Follow
  [BaukitWorkerQueueOldestAgeHigh](worker-queue-oldest-age-high.md).
- Runs fail: follow [BaukitMaintenancePurgeFailed](maintenance-purge-failed.md).
- The CronJob creates no pod: its events name the reason, for example a quota, an admission policy or an
  image that cannot be pulled.

After a fix, start a run of the CronJob and read its result:

```bash
kubectl -n <namespace> create job --from=cronjob/<cronjob> maintenance-manual
kubectl -n <namespace> logs -f job/maintenance-manual
```

To turn maintenance off on purpose, remove the job from the worker or set `maintenance.enabled: false`. Both
alerts then resolve.

## Escalation

Product team. Include whoever answers for data protection when rows are past a promised retention.
