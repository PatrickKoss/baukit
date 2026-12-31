# BaukitAuditArchiveOverdue

## Meaning

The oldest entry of the audit or activity log that should be in the archive is more than 106 days old, and has been for
two days: `audit_archive_oldest_due_age_seconds`. The job writes the value at the end of each run, and the
newest value of the last 26 hours counts. It is 0
when no entry waits. A product without an archive does not have the metric.

The limit follows from the schedule. Entries stay in the database for 92 days and move in segments of 7 days, so a
chain is due when its oldest entry is 99 days old. The next daily run takes it at 100 days at the latest. A chain
with an error waits a day before its next try, which can cost it every second run. 106 days leaves a full week of
runs, so one bad night or a short outage of the store does not raise the alert. The two days on top give a
new archive time to work off old entries.

## Impact

Nothing is lost. The entries are still in the database, which grows. If the policy deletes entries soon after 99 days, they
expire there and never reach the archive.

## First checks

The alert's own signal first, in days:

```promql triage id=oldest-due-days expect="> 106"
max(last_over_time(audit_archive_oldest_due_age_seconds{service="<service>", environment="<environment>"}[26h])) / 86400
```

Each worker keeps the value of its own last run. The one with the newest time counts:

```promql
sort_desc(last_over_time(audit_archive_oldest_due_updated_timestamp_seconds{service="<service>", environment="<environment>"}[26h]))
```

The runs of the last three days by result. `failed` means that a step failed, and an empty answer that no run ended.
`waiting` means that the database moved, was restored or failed over to a replica, and the job writes nothing for
36 hours. `incomplete` means that a run left something out. One slot can count it more than once. The cause is one of
these:

- an error held back a chain or a feed of the activity log, for example a row that can't be read or a feed key that
  does not open
- a segment has a copy in a store that is no longer configured
- a store refused to delete an expired object
- a chain begins with an entry whose time lies in the future
- an archived consent has no row, so nobody knows when it ended, and its payload stays
- work was left after the last of the 48 continuations of a day

```promql
sum by (result) (increase(audit_archive_runs_total{service="<service>", environment="<environment>"}[3d]))
```

The job behind it. `last_error` holds only the code `audit_archive_failed`, the cause is in the log of the worker:

```sql
SELECT status, attempts, run_after, failure_reason, last_error
FROM job_outbox WHERE job_type = 'audit.archive' ORDER BY created_at DESC LIMIT 5;
```

The chains that wait. A `not_before` in the future means that the last try failed:

```sql
SELECT tenant_id, kind, oldest_at, not_before
FROM baukit_audit_archive_chains
WHERE oldest_at < now() - interval '99 days'
ORDER BY oldest_at LIMIT 20;
```

Rows with the kind `billing` count when the chain has segments. With one store only, billing entries stay in the database,
but the purge no longer deletes them once the chain is archived. If no chain waits, the activity log does:

```sql
SELECT count(*), min(occurred_at) FROM baukit_activity_entries
WHERE occurred_at < now() - interval '99 days';
```

## Fix

- Every run is `failed` and the log names the archive store: restore the access, for example the credentials, the
  network policy or the bucket. The next run goes on where the last one stopped.
- The log says `both archive stores are the same`: the two stores point at one bucket. Give the second one a bucket
  of its own.
- The log says `a chain of the audit log could not be archived`: its `error` field names the cause. A chain that does
  not link up is one of them. Then follow [BaukitAuditChainBroken](audit-chain-broken.md).
- Only rows with the kind `billing` wait, and the product went from two stores to one: add the second store again. The purge
  leaves these entries to the archive, and the archive needs two stores for them.
- The log says `the login of the archive job has no right to`: grant the right that the message names. The README of
  `baukit-audit` has the complete `GRANT` block.
- The log says `a chain of the audit log begins with a time in the future`: the clock of a server was wrong when it wrote the entry. The chain
  waits until 99 days after that time. Correct the clock, and leave the entry as it is.
- Only the activity log waits: check the key ring that seals its feeds. See
  [BaukitDataKeyUnopenable](data-key-unopenable.md). The log says `a feed of the activity log could not be archived`
  for each feed that is held back. The other feeds go on.
- The runs are `completed` and the age falls from day to day: the archive is new, or was off for long. One run moves
  up to 200 segments with at most 5,000 entries each from the chains, and as many from the activity log. Wait, or
  silence the alert until the backlog is gone.
- `job_outbox` has no row for the job, or a `pending` one with a `run_after` in the past: the worker does not start
  it. The worker must call `enqueue_initial` for the archive job at startup and pass its recurring job to the
  runner. For a row that nobody claims, follow [BaukitWorkerQueueOldestAgeHigh](worker-queue-oldest-age-high.md).

Do not delete old entries by hand. The alert stops after the first run that leaves nothing older than 106 days. It
does not matter which worker ran the job. It also stops when no run sets the value for 26 hours, and then
[BaukitAuditArchiveStale](audit-archive-stale.md) fires.

## Escalation

Product team. Page the platform team when the store or the database refuses the job.
