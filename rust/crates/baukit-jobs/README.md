# baukit-jobs

`baukit-jobs` provides a durable PostgreSQL job store/outbox and a concurrent
worker runner. Products own job identifiers, JSON payload types, handlers, and
migration order.

Optional owner-scoped enqueue and erasure are not implemented. The accepted
[durable job ownership decision](../../../docs/adr/0021-job-ownership-keys-for-erasure.md)
defines the compatibility and migration requirements for that later change.

## Migration

Copy `migrations/0001_baukit_jobs.sql`,
`migrations/0002_baukit_jobs_failure_reason.sql`,
`migrations/0003_baukit_jobs_claim_by_type.sql`,
`migrations/0004_baukit_jobs_active_deduplication.sql`,
`migrations/0005_baukit_jobs_deferrals.sql`,
`migrations/0006_baukit_jobs_concurrency_key.sql`,
`migrations/0007_baukit_jobs_validate_checks.sql`,
`migrations/0008_baukit_jobs_running_key_index.sql`,
`migrations/0009_baukit_jobs_trace_context.sql`,
`migrations/0010_baukit_jobs_trace_seq.sql`, and
`migrations/0011_baukit_jobs_claims.sql` into the product's own
migrations in that order. `0008` starts with `-- no-transaction`, so sqlx runs
it outside a transaction and builds the index concurrently. Do not point a production service at this crate
directory and do not run schema changes during application startup. A product
may add foreign keys or indexes in a later migration, but the lifecycle columns
and constraints used by the claim query must remain compatible.

Products already using the v0.5.1 schema must add the following as a new
ordered migration (also available as `POSTGRES_MIGRATION_0002_SQL`):

```sql
ALTER TABLE job_outbox
    ADD COLUMN failure_reason TEXT;

UPDATE job_outbox
SET failure_reason = CASE
    WHEN attempts >= max_attempts THEN 'attempts_exhausted'
    ELSE 'permanent'
END
WHERE status = 'failed';

ALTER TABLE job_outbox
    ADD CONSTRAINT job_outbox_failure_reason_value_check CHECK (
        failure_reason IS NULL OR failure_reason IN ('permanent', 'attempts_exhausted')
    ),
    ADD CONSTRAINT job_outbox_failure_reason_status_check CHECK (
        (status = 'failed') = (failure_reason IS NOT NULL)
    );
```

The backfill classifies a legacy failed row as `attempts_exhausted` when
`attempts >= max_attempts`; all other legacy failed rows become `permanent`.

Products that already applied 0001 and 0002 add
`migrations/0003_baukit_jobs_claim_by_type.sql` (also available as
`POSTGRES_MIGRATION_0003_SQL`) as a new ordered migration. It rebuilds
`job_outbox_claim_idx` on `(job_type, run_after, created_at, id)` for pending
rows, so a claim reads only rows of the types it asks for. The migration drops
and recreates the index in one transaction, which blocks reads and writes on
`job_outbox` until it commits.

Products with migrations 0001 through 0003 already applied must copy
`rust/crates/baukit-jobs/migrations/0004_baukit_jobs_active_deduplication.sql`
from the Baukit repository as their next ordered migration. The same SQL is
available as `POSTGRES_MIGRATION_0004_SQL`. Apply it before upgrading the
store, including callers that only use existing enqueue and claim methods.
Returned `Job` values now read both new columns. This is a breaking change for
custom stores or tests that construct `Job`: set `dedupe_key` and
`pending_dedupe_key`, usually to `None`. `Job` remains constructible for custom
`JobStore` implementations. `NewJob` and existing method signatures are unchanged.

The migration adds nullable `dedupe_key` and `pending_dedupe_key` columns. Its
independent partial unique indexes cover pending or running jobs with a
non-null `dedupe_key`, and pending jobs with a non-null `pending_dedupe_key`.
The permanent idempotency index stays unchanged. The CHECK constraints scan
`job_outbox` under `ACCESS EXCLUSIVE`, and the index builds also scan the table
while the migration holds that lock until commit. On a large outbox, split
this into product-owned rollout steps: add the columns and CHECK constraints
with `NOT VALID` in a short transaction, run `VALIDATE CONSTRAINT` separately,
and build each index with `CREATE UNIQUE INDEX CONCURRENTLY` outside a
transaction. Finish all steps before upgrading producers or workers.

Existing rows keep null dedupe keys. The first deduplicated enqueue can create
a duplicate beside an existing pending row after deployment. For idempotent
handlers, a product can accept that extra run. Otherwise pause producers and
workers and backfill the chosen mode's key in a product migration before
switching producers. For example, key only the newest pending `cache.refresh`
row per `resource_id`, even when legacy rows share that key:

```sql
-- Run after 0004, inside the product migration's transaction.
LOCK TABLE job_outbox IN SHARE ROW EXCLUSIVE MODE;
WITH newest AS (
    SELECT DISTINCT ON (payload->>'resource_id')
        id, 'resource:' || (payload->>'resource_id') AS dedupe_key
    FROM job_outbox
    WHERE job_type = 'cache.refresh' AND status = 'pending'
        AND payload->>'resource_id' IS NOT NULL
    ORDER BY payload->>'resource_id', created_at DESC, id DESC
)
UPDATE job_outbox AS job
SET pending_dedupe_key = newest.dedupe_key
FROM newest
WHERE job.id = newest.id;
```

Older pending rows remain unkeyed and will still run unless the product
cancels them. The key expression must match the product's producer exactly.
Use `dedupe_key` for active-job mode and include running rows when backfilling
that mode. Resolve any duplicate keys in its wider set first. Unkeyed legacy
rows remain outside deduplication until the product backfills them or they
finish.
Upgrade workers before enabling pending-only producers so every claim clears
the pending key.

New worker and authenticated backend templates include the same SQL in
`backend/migrations/0007_baukit_jobs_active_deduplication.sql`. Existing products
must add their own migration, without editing one they already applied.

Products with migrations 0001 through 0004 applied add
`migrations/0005_baukit_jobs_deferrals.sql` (also available as
`POSTGRES_MIGRATION_0005_SQL`) as their next migration before upgrading. It
adds `deferrals integer not null default 0`. Add `0006`, `0007` and `0008`
after it. Every claim and enqueue returns the
column, so the store fails without it. Code that constructs `Job` sets
`deferrals`, usually to `0`.

`migrations/0011_baukit_jobs_claims.sql` (also available as
`POSTGRES_MIGRATION_0011_SQL`) adds `claims bigint not null default 0`. Every
claim raises it and nothing lowers it. Every write under a `JobLease` compares
it, so the store fails without the column. Stop the workers of older versions
before the new ones start: an older worker does not raise `claims`.

The terminal cleanup and fixed UTC slot APIs added after 0.2.1 need no schema
migration. Cleanup is a `PostgresJobStore` method, so custom `JobStore`
implementations also need no code change.

Use `PostgresJobStore::enqueue_in_transaction` to commit a domain mutation and
its outbox row atomically. If a job's product-side result is stored in the same
PostgreSQL database, use `complete_lease_in_transaction` after writing the result so
both changes commit together. Pass `JobCancellation::lease()`, which binds the
worker id and the claimed attempt. After the transaction commits, call
`JobCancellation::mark_completed_in_transaction()` and return success
immediately; the runner will record success without attempting a second job
transition. External side effects still need an idempotency key at the
destination because a crashed worker's expired lease is reclaimed.

Handlers classify failures with `JobError::permanent`, `JobError::retryable`,
`JobError::retryable_after`, or `JobError::deferred`. `retryable_after`
preserves a provider's `Retry-After` signal instead of using the runner's
exponential delay; the job's `max_attempts` remains authoritative.
`deferred(message, delay)` is for a dependency that refuses work for a known
time, such as an open circuit breaker. The runner releases the job to pending
at `now + delay`, gives the attempt back and increments `deferrals`. After
`WorkerConfig::max_deferrals` (default 100) such releases, a deferral consumes
an attempt, and on the final attempt the job fails with `attempts_exhausted`.
Each deferral increments `worker_job_deferrals_total{job_kind}`. Terminal jobs keep status `failed`
and expose `failure_reason` as `permanent` or `attempts_exhausted` alongside
the bounded diagnostic `last_error`.

The runner logs WARN `job failed` when a job fails for good, and INFO
`job attempt failed, the job runs again` for each retry. Both have `job_kind`,
`job_id`, `job_attempt`, `job_max_attempts` and `error_code`, and a retry has
`retry_in_ms`. Use a code such as `provider_unavailable` as the message of a
`JobError`: `error_code` is the message when it is lower-case snake case of at
most 48 characters, and `unclassified` otherwise. The text of an unclassified
error is only in `last_error`, because it can hold personal data. The cause
behind a code is in no line of the runner. Log it where the code replaces it,
with `JobError::retryable("provider_unavailable").log_cause(&error)`: one WARN
line without the values of a database row or of the payload. A job whose
last lease expired gets the same WARN from the next claim, with `lease_expired`.
[The jobs guide](https://github.com/PatrickKoss/baukit/blob/main/docs/guide/jobs.md#write-the-handler)
lists the runner's own codes.

## Deduplicate against active jobs

Use `PostgresJobStore::enqueue_deduplicated(job, dedupe_key)` when only one
pending or running job of a type should exist for a key. For a domain mutation
and enqueue that must commit together, call
`enqueue_deduplicated_in_transaction(&mut transaction, job, dedupe_key)`.

```rust
use baukit_jobs::NewJob;
use serde_json::json;
# use baukit_jobs::{EnqueueOutcome, PostgresJobStore, StoreError};
# async fn example(jobs: PostgresJobStore) -> Result<EnqueueOutcome, StoreError> {

let outcome = jobs
    .enqueue_deduplicated(
        NewJob::new("cache.refresh", json!({"resource_id": 42}), 3),
        "resource:42",
    )
    .await?;
# Ok(outcome)
# }
```

The key is scoped to `job_type`, must contain 1 to 500 characters, and cannot
be blank. Pass a `NewJob` without an idempotency key. Combining an idempotency
key with deduplication returns `StoreError::InvalidInput`. `enqueue` and
`enqueue_in_transaction` still deduplicate by idempotency key across every
status, for as long as that row exists. Permanent, active-job, and pending-only
keys are independent.

| Existing job with the same type and dedupe key | Result |
| --- | --- |
| Pending, including a future schedule or retry | Return it with `created = false` |
| Running, including an expired lease or cancellation request | Return it with `created = false` |
| Succeeded, failed, or cancelled | Insert a new job with `created = true` |
| None | Insert a new job with `created = true` |

A duplicate returns the existing job's payload, schedule, attempt budget, and
lease without changing them. Concurrent enqueues cannot insert two active
rows. The store locks an existing active row until commit and retries if a
conflicting row becomes terminal before the lookup. Keep caller-owned
transactions short. At repeatable read or serializable isolation, callers
must retry the whole transaction after a PostgreSQL serialization failure.

Retries and lease recovery keep the dedupe key. Requesting cancellation of a
running job keeps the key occupied until the job becomes terminal. Cancelling
a pending job releases it immediately. The existing cancellation methods that
take a key match permanent idempotency keys; use the returned job ID to cancel
an active-deduplicated job. `Job::dedupe_key` exposes the key, including on
terminal jobs, for inspection and product-owned queries.

## Deduplicate against pending jobs

Use `PostgresJobStore::enqueue_pending_deduplicated(job, dedupe_key)` when an
update during a running job needs a follow-up. The running job may have read
state before the update. Repeated updates share one pending follow-up without
changing its payload, schedule, or attempt budget. The caller-owned transaction
variant is
`enqueue_pending_deduplicated_in_transaction(&mut transaction, job, dedupe_key)`.
A separate method pair keeps existing signatures and active-job behavior intact.

| Existing pending-only job with the same type and key | Result |
| --- | --- |
| Pending, including a future schedule | Return it with `created = false` |
| Running, with no pending follow-up | Insert one pending job with `created = true` |
| Running, with a pending follow-up | Return the follow-up with `created = false` |
| Succeeded, failed, cancelled, or none | Insert a new job with `created = true` |

`Job::pending_dedupe_key` holds this reservation until the first claim. Claiming
clears it atomically, so another enqueue can create the next follow-up. A claimed
job's retries and lease recovery keep its ID and attempt budget but have no
pending key. A retry can therefore coexist with the keyed pending follow-up;
it does not replace or deduplicate that follow-up. Handlers must tolerate repeat
runs, as they already do for lease recovery. Cancelling a pending job releases
its key immediately. Use the returned job ID for cancellation.

Both method pairs use the same key validation, row locking, concurrency, and
transaction rules. They use separate columns and indexes, so the same type and
key can have one active-job row and one pending-only reservation at once.
Neither mode returns a row created in the other mode. Pick one mode for each
producer flow; changing modes requires a product rollout decision about old jobs.

## Terminal-job cleanup

Call `PostgresJobStore::cleanup_terminal_jobs` with separate `updated_at`
cutoffs for succeeded, cancelled, and failed jobs. The batch size must be from
1 through `MAX_TERMINAL_JOB_CLEANUP_BATCH_SIZE`. One call deletes at most that
many rows in total and returns committed counts for each terminal status.

Cleanup never selects pending or running jobs. This includes a running job with
an expired lease. Rows locked by another transaction are skipped, so one
maintenance pass does not wait for a claim or completion transaction. The
application owns cutoff durations, call frequency, shutdown handling, metrics,
and cleanup for product tables. Repeat bounded calls if a maintenance window
should drain the backlog.

Configure `retain_kinds(&["suite.events.deliver", "suite.links.revoke"])` on
every store used for terminal cleanup when another component owns cleanup for
those kinds. Their succeeded, cancelled, and failed jobs survive every cutoff
and do not count toward the batch limit. Products using `baukit-suite` can pass
`&baukit_suite::SUITE_JOB_TYPES` instead of spelling the kinds.

Use `retain_failed_kinds(&["identity.account.delete"])` to keep only failed jobs
for inspection and repair. Both builders can be set on the same store. Kinds
in both lists are retained in every terminal status.

## Fixed recurring UTC slots

`FixedUtcInterval` calculates whole-second UTC slots anchored at the Unix
epoch. `slot_at` returns the slot containing a timestamp. `next_slot` accepts
the current job's slot and the handler's observed clock time, then returns the
first boundary after both. A job delayed from 12:00 until 12:47 on an hourly
interval schedules 13:00, not 13:47. If several slots were missed, the helper
skips them. If the clock moves backward, it still advances beyond the current
job's slot.

Use `FixedUtcSlot::identifier` as the job's idempotency key and
`FixedUtcSlot::starts_at` as `run_after`. Enqueue the next slot before reporting
the current handler as successful. When the handler writes product data in
PostgreSQL, put those writes, `enqueue_in_transaction`, and
`complete_lease_in_transaction` in one transaction. Commit it, call
`JobCancellation::mark_completed_in_transaction`, and then return success.
An enqueue error must leave the current attempt unsuccessful so the worker can
retry it. Duplicate delivery and process restart calculate the same identifier,
and the existing enqueue contract returns the first row.

The application still owns the interval, initial seed, job type, payload,
catch-up policy, and decision to stop recurring work. `FixedUtcInterval` does
not parse cron expressions or run a scheduler.

### Recurring chains that survive a failed slot

`RecurringJob::new(job_type, interval, max_attempts)` fixes that row shape:
payload `{"slot": <slot start>}`, `run_after` at the slot start and the slot
identifier as idempotency key. `with_key_prefix("feed.refresh:")` puts a prefix
in front of that key, for a type whose slots you queued by hand under such keys
before. `job_for(slot)` builds a slot's row and
`next_job(job, now)` the row the handler enqueues on success. Register it with
`WorkerRunner::with_recurring`: when a slot fails for good, the runner enqueues
the next slot itself, so one bad day does not stop the chain. Every
`queue_sample_interval` it also checks each registered type, and enqueues the
next slot when no row is pending or running. That brings the chain back after a
worker died on the last attempt, with no restart. It never enqueues the current
slot, because a finished row may be purged already. A chain ends only when no
worker registers the job. Call
`RecurringJob::enqueue_initial(&store, now)` from every replica at startup. It
enqueues the current slot, or the next one when the current slot already
failed or was cancelled. To skip a single run, cancel its slot. The chain goes
on with the slot after it.

## Per-key recurring jitter

Create `FixedUtcJitter::new(fraction)` with a finite fraction in `(0, 1]`, then
call `interval.run_at(slot, key, jitter)` for `run_after`. It adds whole seconds
in `0..=min(floor(interval_seconds * fraction), interval_seconds - 1)`. The run
time stays inside its slot, even with fraction `1.0`. A bound below one second
gives no offset. Timestamp overflow returns
`FixedUtcIntervalError::OutOfRange`.

The offset uses 64-bit FNV-1a over the key's UTF-8 bytes, with offset basis
`14695981039346656037`, prime `1099511628211`, wrapping arithmetic, and modulo
`bound + 1`. The bound uses IEEE 754 binary64 multiplication, capped at one
second less than the interval. The algorithm stays fixed across releases,
platforms, and restarts.
A connection keeps the same offset in every slot. For an hourly interval and
fraction `0.1`, `connection:1` runs 345 seconds after the boundary.

`slot.identifier()` and `next_slot` still use the unshifted UTC boundary.
For per-connection jobs, compose the connection key with `slot.identifier()`
as the idempotency key. Jitter affects only `run_after`.

## Cancellation in a domain transaction

Use `request_cancellation_by_key_in_transaction` for an exact idempotency key,
or `request_cancellation_by_key_prefix_in_transaction` for all keys with a
literal prefix. Both take a caller-owned PostgreSQL transaction, job type,
key or prefix, and timestamp. This lets a connection delete and cancellation
of its poll jobs commit together. Prefixes must contain 1 to 500 characters
and cannot be blank. `%` and `_` match literally.

Pending jobs become cancelled with locks cleared. Running jobs keep their
lease and receive `cancel_requested_at` for the runner's cancellation path.
A running job with a request never goes back to pending. An attempt that ends
with success, a retryable error, a timeout or a deferral ends the job as
cancelled, also on its last attempt. A permanent error ends it as failed and
keeps the error text. A handler with `finishes_despite_cancellation` can still record its
success. `record_failure` returns `None` for the refused retry, so
a caller other than `WorkerRunner` calls `cancel` next.
Terminal jobs and other job types stay untouched. `CancellationOutcome`
reports `cancelled_pending` and `cancellation_requested_running` counts.
Repeat requests count matching running jobs again. Changes become visible
after commit; rollback preserves the jobs.

## Lease checks before intermediate writes

Two methods ask whether an attempt still owns its job, inside the transaction that
writes product state. Both return true only when the job is running, the worker owns
it with the same attempt, its lease expires strictly after `now`, and no cancellation
was requested. That is the condition of completion. Neither changes the job.

| Method | Row lock | Use it when |
|---|---|---|
| `check_lease_held_in_transaction` | `FOR UPDATE` until commit or rollback | the transaction ends well within one lease. The job may complete in a later transaction |
| `check_lease_held_without_lock` | none | the transaction may outlast one lease, and it completes the job itself |

### With the lock

No other worker can claim the job between the check and the commit, because a claim skips
a locked row. Two attempts never write at the same time, and an attempt that starts later
sees what the earlier one committed.

The lock also holds up the runner's lease renewal and a cancellation request. `WorkerRunner` renews every third of
the lease, so while renewals succeed a transaction that starts with the check has about two
thirds of `lease_duration` left, 40 s of the default 60 s. When the lease ends without a renewal, the runner drops the
handler, its open transaction rolls back, and the next attempt starts from the beginning.

### Without the lock

The runner renews the lease on another connection while the transaction is open, so the
work may take longer than one lease. Cancellation and another worker's claim go on too, and
the answer can be out of date right after the call. Only completion decides. Call
`complete_lease_in_transaction` with a fresh timestamp in the same transaction, and roll back
when it returns false. A result that commits without that call has no protection.

### Result and completion in two transactions

A handler can write its result in transaction A, commit it, and complete the job later, in
transaction B or by returning `Ok(())`.

Safe, with the locking check in A: no second worker claims the job before A commits, and an
attempt that has lost its lease writes nothing, because its check returns false.

Not safe: that the job runs only once. The lock ends with A. If the lease has expired by then,
another worker can claim the job right after the commit, and the first worker's completion returns
false because the claim number has changed. The same happens when the process dies between A
and B. The result is there and the job runs again. If the lease expires in the last attempt, the job ends
as failed, and after a cancellation request it ends as cancelled, each time with the result committed.
So the handler must look for an existing result first, or a unique key must stop the second one.
A repeated `check_lease_held_in_transaction` does not help, because the second attempt owns its lease.

To close the gap, move the completion into A:

```rust,ignore
let mut transaction = pool.begin().await?;
if !store
    .check_lease_held_without_lock(&mut transaction, cancellation.lease(), clock.now())
    .await?
{
    return Err(JobError::retryable("job_lease_lost"));
}
write_result(&mut transaction).await?;
if !store
    .complete_lease_in_transaction(&mut transaction, cancellation.lease(), clock.now())
    .await?
{
    return Err(JobError::retryable("job_lease_lost"));
}
transaction.commit().await?;
cancellation.mark_completed_in_transaction();
Ok(())
```

Now the result and the completion commit together or not at all. A handler with several result
transactions completes in the last one and keeps the locking check in the others.

## Runtime assertions

The store checks properties of `models/JobLease` with `baukit-trace` assertions. A claim checks that the attempt it took lies in `1..=max_attempts` (`jobs.lease.attempts_bounded`) and that the new lease belongs to the claiming worker and is live (`jobs.lease.at_most_one_live`). An owned complete, cancel or failure checks that the row it changed has the lease's claim number (`jobs.lease.write_by_latest_attempt`). A failed `always!` increments `baukit_assertion_failures_total` and logs an error, and the call goes on as before. Tests call `baukit_test::assertions::check()` to fail on it.

## Claiming by job type

`JobStore::claim` takes the set of job types the caller can handle and claims
only rows whose `job_type` is in that set. `WorkerRunner` passes its handler's
`job_types()` on every claim. Several runners with disjoint handlers can share
one outbox without taking each other's work. An empty set is rejected with
`StoreError::InvalidInput`, as are blank or overlong entries.

A job type that no running handler declares stays `pending` with zero attempts.
Runner gauges only count the runner's own job types, so no runner reports such
a row. Check the table directly when a type has no worker.

Claim recovery still runs for every type. Before selecting a row, a claim
cancels expired leases that carry a cancellation request and fails expired
final attempts, whatever their type. Neither transition runs a handler. A claim
skips such a job while another transaction holds its row, so the job can still be
`running` after the claim. The next claim after that transaction ends it.
Reclaiming an expired lease for another attempt stays limited to the requested
types.

Custom `JobStore` implementations must apply the same type filter to pending
rows and to expired leases they reclaim.

## Per-key concurrency

`NewJob::concurrency_key(key)` tags a job with a key, such as the peer
application a delivery calls. With `WorkerConfig::max_per_key = Some(n)` the
claim skips ready rows whose key already has `n` running jobs with a live lease,
so a hanging peer holds at most `n` worker slots while other keys keep flowing.
Keys are shared across job types. Jobs without a key are never limited. The
claim takes a transaction-scoped advisory lock per key before it recounts, so
concurrent workers cannot both take a key's last slot. Apply migration 0006,
whose partial index keeps that count to the running rows of one key.

## Outbound calls and open circuits

Enable the `egress` feature and map a failed `GuardedClient` call with
`baukit_jobs::egress_job_error(&error)`. An open circuit or a full bulkhead
becomes `JobError::deferred` for the time the breaker names, so a dead provider
does not burn the job's attempts. Other errors keep their retry class: a
provider delay becomes `retryable_after`, transport failures and timeouts
`retryable`, and refused destinations or permanent statuses `permanent`.

```rust,ignore
let response = client.execute(request).await.map_err(|error| egress_job_error(&error))?;
```

## Requeue failed jobs

`PostgresJobStore::requeue_failed(job_type, ids)` returns failed rows of one
type to pending with zero attempts and deferrals and no failure reason, ready
now. `claims` keeps its value, so a worker that still holds a lease from before
the requeue cannot write the job. It takes 1 to `MAX_REQUEUE_BATCH_SIZE` (1000) ids, ignores ids of other
types or statuses, and returns the ids it requeued. A failed row whose active
dedupe key is held by a pending or running row stays failed. The `jobs`
feature of `baukit-ops` serves it as `POST /admin/jobs/requeue` for the
private operations listener. `requeue_failed_jobs_router(store, job_types,
admin_token)` takes the token as a `baukit_config::LiveSecret`, reads it on every
request and requires `Authorization: Bearer <token>`, compared in constant time. A missing, wrong or
empty token gets `401 unauthenticated` in the standard error envelope.

## Runtime and operations

Create one `WorkerRunner` with a product `JobHandler` and run it in a
`baukit_runtime::TaskSupervisor`. Pass the same process `ShutdownToken` to the
runner. Wire `WorkerRunner::ready` (or `JobStore::ready`) into the worker
readiness checks. The probe executes the `FOR UPDATE SKIP LOCKED` claim-query
shape with `LIMIT 0`, so it detects a missing or incompatible outbox table
without consuming work. Also wire `WorkerRunner::store_health()`, taken before
`run`, into readiness: it turns false at the first failing store call in the
runner loop and back to true at the next success.

An empty claim doubles the delay before the next one from `poll_interval`
(250 ms) up to `idle_poll_max` (5 s); a claim resets it. Running attempts check
durable cancellation every `cancellation_poll_interval` (2 s). An idle replica
therefore issues well under one query per second. For low latency anyway, pass
a `JobWakeup` to `WorkerRunner::with_wakeup` and start
`spawn_enqueue_listener(pool, wakeup, shutdown)`. Every enqueue and requeue
sends `NOTIFY job_enqueued` inside its own transaction, so the listener hears
it after commit. The listener opens one connection with the connect options of the
pool it gets and takes no place in that pool. Build the pool with `DatabaseConfig::listener_config`, which connects to
PostgreSQL directly when `url` goes through a transaction-mode pooler.
It reconnects with jittered backoff and polling continues while it is down. After
a quiet minute it asks PostgreSQL for an answer, so it also notices a connection
that the network dropped without an error.
A reconnect uses the pool's current connect options. If the listener has a pool
of its own, run `baukit_ops::refresh_credentials` for that pool too, so
the listener follows rotated credentials.

Failed attempts retry after a full-jitter delay drawn from
`baukit_resilience::Backoff`: uniform between zero and
`min(retry_max, retry_initial * 2^(attempt - 1))`. `WorkerRunner::with_jitter`
replaces the random source for tests.

Store errors in the loop do not end `run`. The runner logs them and retries
with full-jitter exponential backoff that starts at `poll_interval` and stops
growing at 30 s. Each claim and queue sample is bounded by
`WorkerConfig::store_call_timeout` (default 5 s), so a database that hangs
instead of failing also turns health red, as `StoreError::Timeout`. A claim that
times out stays in flight, and the runner starts no other claim until that one
returns. If it commits late, its job runs as soon as the runner sees the result.
If the lease would end before its first renewal, the runner releases the job with
its attempt instead. A claim that commits after its whole lease has passed cannot
be released: the job waits for another claim, and the attempt is used. Running
attempts keep going until their lease expires. An attempt that cannot record its
outcome because its lease is gone logs a warning and increments
`worker_lease_expired_total{queue}`. Only invalid configuration, a panic while
claiming and a panic in the runner's own code end `run` with an error.

A panic in the handler ends that attempt and no other. The runner drops the
handler, cancels the attempt's `JobCancellation` (as it also does when a handler
returns an error or defers), logs `job handler panicked`
with the job id, kind and attempt, and records a retryable failure with
`last_error = 'panicked'`. The job retries with the usual backoff and fails with
`attempts_exhausted` after its last attempt. A panic during shutdown is recorded
the same way and uses the attempt. A job with a cancellation request becomes
`cancelled`. If the job already completed in the handler's transaction, the
panic changes nothing. The runner writes the panic text neither to the row nor
to its log line, because it can hold user data. The panic hook of
`baukit-telemetry` logs the file and line and raises
`panics_total{file,line}`. Without it, Rust's own hook prints the text to
stderr. Catching needs `panic = "unwind"`, which is Cargo's default. With
`panic = "abort"` a panic still ends the process.

The same handler value serves the next jobs after a panic. If a panic can leave
it unusable, for example with a poisoned `std::sync::Mutex`, return
`JobError::stopping_worker` when it finds itself in that state, so the worker
drains and the process can restart.

Leases default to 60 s. While a handler runs, the runner renews the lease every
`lease_duration / 3` with `JobStore::heartbeat`. If renewal finds the lease
gone, or no renewal succeeds before it expires, the runner drops the handler and
counts a lease expiry. `job_timeout`
no longer has to be shorter than the lease.

On shutdown the runner stops claiming and cancels every attempt's
`JobCancellation`. It waits for attempts until `release_reserve` (default 5 s, at most
half of the drain timeout) before the `ShutdownToken` deadline. Then it drops the handlers still running
and calls `JobStore::release(.., ReleaseReason::Shutdown, ..)` for each, so another
worker claims them at once with the same attempt count. An attempt that ends in
a retryable error after shutdown began is released the same way, so a job on
its final attempt is not failed by a rollout. A `job_timeout` that fires during
drain is still recorded as a failure. A claim still in flight when
shutdown begins is awaited until the same point and released. If it is still
running then, the runner stops waiting and lease expiry recovers the job.
Shutdown releases leave `deferrals` unchanged, so rollouts never push a job
toward `max_deferrals`.

The runner emits the telemetry-spec §2.4 families. Job and queue labels come
only from the handler and runner's static identifiers. Configure process
telemetry with `baukit-telemetry`; it owns the real Prometheus histogram buckets
for `worker_job_duration_seconds`.

Store-owned claim, enqueue, and readiness transactions finish in owned tasks even if their
caller is cancelled. A claim abandoned by a crashed worker stays leased until
lease expiry, then a matching worker can recover it. Each such claim consumes an
attempt.

The runner samples `worker_queue_oldest_age_seconds{queue}` and
`worker_queue_depth{queue,status}` every `queue_sample_interval` (default 15 s)
for its handler's job types. Age is measured from `run_after` of the oldest
pending row that is due, so rows scheduled for later, such as the next recurring
slot, report zero. Depth covers `pending`, `running` and `failed` rows.
Cancelled attempts count as `worker_job_runs_total{outcome="cancelled"}`.

Call `retain_failed_kinds(&["identity.account.delete"])` on every store used for
terminal cleanup when identity deletion failures need repair. The exclusion
applies only to failed jobs. Successful and cancelled jobs still expire unless
their kind is also passed to `retain_kinds`.

Transactions passed to the store's transaction methods stay owned by the
caller. These methods do not start or commit a transaction.

## Trace context

`NewJob::new` captures the current span's W3C `traceparent` and `tracestate`
through the global propagator, plus the request id that `baukit-http` scopes,
and the store writes them to `job_outbox.trace_context`. The runner runs each
attempt in a span named `job {kind}`. That span starts a new trace and carries
a span link to the enqueuing span, so a retry hours later does not stretch the
request's trace. It also records `request_id`, so the job's log lines carry the
request id of the call that enqueued it. Rows without a captured context store
`NULL` and run without a link.

## Trace validation

The `trace-validation` feature is for tests and local trace runs only and is off
by default. It also turns on `baukit-telemetry/trace-validation`, so a binary
built with it refuses to start in staging and production.

With it on, `PostgresJobStore::with_trace_sink` takes a
`baukit_trace::SelectedTraceSink`, and the store writes one `JobLease` trace line
after each enqueue, claim, sweep, `complete`, `record_failure`, `release`,
`cancel`, `heartbeat`, `request_cancellation` and `requeue_failed`. A process with several stores builds one
`JobTrace::from_env("<role>-<host>")` and attaches it to each with
`PostgresJobStore::with_trace`, so they share one file and one clock.
`models/trace-check.sh` checks those files against the TLA+ model in
`models/JobLease`, one job at a time; its README lists every event and the
state it logs.

Each event's `seq` is `nextval('baukit_trace_seq')`, returned by the statement
that writes the row while it holds the row lock. Apply `0010` first. Events
from several processes then merge in commit order; `baukit models trace
--collect` does that merge. A write that matched no row holds no lock, so it
takes its `seq` from a separate `nextval` after the statement. Enqueue puts the
process's Lamport clock in the job's `tracestate` as `baukit=lc:<n>`, and claim
moves the worker's clock past it. `enqueue_in_transaction` writes its `Enqueue`
before the caller commits; no claim can see the row earlier, so the order holds,
and a rollback leaves a lone `Enqueue` the model accepts. The other
`*_in_transaction` methods emit nothing. With the feature off the store carries
no sink, the statements do not touch the sequence, and `baukit-trace` is not a
dependency.
