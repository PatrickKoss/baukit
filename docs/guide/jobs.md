# Run durable jobs in a worker

At the end of this page your product writes a job in the same transaction as its domain change, a
separate worker process claims and runs it, recurring work schedules itself, old jobs get cleaned
up, and the worker runs in the cluster with alerts. It is for product developers who generate a
backend with `--worker` or add `baukit-jobs` by hand.

## Generate the worker

`--worker` needs `--backend`:

```bash
baukit new my-product --backend --worker
```

The worker capability adds these files to the backend workspace:

- `backend/crates/<app>-worker/src/lib.rs`, the job handler. From `templates/worker/backend/crates/__app__-worker/src/lib.rs`.
- `backend/crates/<app>-bin/src/bin/worker.rs`, the worker process. From `templates/worker/backend/crates/__app__-bin/src/bin/worker.rs`.
- `backend/migrations/0003_baukit_jobs.sql`, `0007_baukit_jobs_active_deduplication.sql` and `0012` to `0015` (deferrals, concurrency keys, check validation and the running-key index), the product-owned copy of the outbox schema.
- `backend/tests/worker_integration.rs`, a PostgreSQL integration test.
- `docs/durable-jobs.md`, the product-side maintenance notes.

`make run-worker` starts the worker locally. `baukit.toml` records the capability as `worker = true`.

## Own the schema

The `job_outbox` table belongs to the product. `baukit-jobs` never runs migrations at startup.
A product that adds the crate without the template copies the reference migrations from
`rust/crates/baukit-jobs/migrations/` into its own ordered migrations, `0001` through `0011` in
order. `0008_baukit_jobs_running_key_index.sql` starts with `-- no-transaction` and builds its
index `CONCURRENTLY`. If your migration runner ignores that marker, run the file on its own. The crate README lists the extra steps for products that applied an older subset, and how
to split `0004` on a large outbox.

The table checks `updated_at >= created_at`, and the two values come from different pods. The crate
writes the later of its own clock and `created_at`, so a worker whose clock is behind still claims.
SQL of your own that updates `job_outbox` does the same:
`updated_at = GREATEST($1, created_at)`.

## Enqueue in the domain transaction

`PostgresJobStore::enqueue_in_transaction` writes the outbox row in a transaction the caller owns.
The domain row and the job then commit or roll back together. The generated item repository does
this when it creates an item, in `templates/backend/backend/crates/__app__-postgres/src/lib.rs`:

```rust
PostgresJobStore::new(self.pool.clone())
    .enqueue_in_transaction(
        &mut transaction,
        NewJob::new(ITEM_CREATED_JOB_TYPE, payload, 3)
            .idempotency_key(created_job_key(owner, created.id)),
    )
    .await
    .map_err(RepositoryError::unavailable)?;
```

`NewJob::new` takes the job type, a JSON payload and the attempt budget. The idempotency key
deduplicates across every status for as long as the row exists, so a retried request does not
enqueue twice. The key is unique for its job type over all owners. When a client can pick the ID, put
the owner in the key too, or the second account that sends the same ID gets no job. A finished job
stays after an account is erased, so `created_job_key` hashes the owner and the ID with
`Uuid::new_v5` and stores neither the subject nor the owner ID.

Two other modes deduplicate against a narrower set:

- `enqueue_deduplicated` returns the existing pending or running job with the same type and key.
- `enqueue_pending_deduplicated` allows one pending follow-up while a job with that key runs. Use it
  when an update during a run needs another pass.

Both have `_in_transaction` variants. Neither accepts a `NewJob` that also carries an idempotency
key. The tables of outcomes are in the
[baukit-jobs README](../../rust/crates/baukit-jobs/README.md#deduplicate-against-active-jobs).

### Check the ids in a payload

A worker has no signed-in user. It acts for the tenant and on the rows that the payload names, so the
enqueue is the last place that can refuse a foreign id. Take the owner from the authenticated principal,
never from the request body. Load every row the caller names with the owner in the `WHERE`, and put only
ids that came back into the payload:

```rust
async fn request_export(
    pool: &PgPool,
    owner_id: &str,
    report_id: i64,
) -> Result<bool, Box<dyn Error>> {
    let mut transaction = pool.begin().await?;
    let report: Option<i64> =
        sqlx::query_scalar("SELECT id FROM reports WHERE owner_id = $1 AND id = $2 FOR SHARE")
            .bind(owner_id)
            .bind(report_id)
            .fetch_optional(&mut *transaction)
            .await?;
    let Some(report_id) = report else {
        return Ok(false);
    };
    let payload = json!({ "owner_id": owner_id, "report_id": report_id });
    PostgresJobStore::new(pool.clone())
        .enqueue_in_transaction(&mut transaction, NewJob::new(REPORT_EXPORT, payload, 3))
        .await?;
    transaction.commit().await?;
    Ok(true)
}
```

Answer `false` with the same 404 as a missing report, so the caller cannot probe for ids of other
tenants. The handler puts `owner_id` into the `WHERE` of its own queries too, because the row can change
owner or disappear before the job runs.

No lint can tell a checked id from an unchecked one. Write a test for each job whose payload names a
tenant or a row: a second owner asks for the first owner's row, and the outbox stays empty.
`rust/crates/baukit-jobs/tests/postgres_tenant_payload.rs` runs the function above that way.

## Write the handler

A handler implements `JobHandler`. `job_types()` returns static strings. The runner claims only
those types, and they become the `job_kind` metric label, so never build them from payload data.
The generated handler, from `templates/worker/backend/crates/__app__-worker/src/lib.rs`:

```rust
impl JobHandler for DemoJobHandler {
    fn job_types(&self) -> &'static [&'static str] {
        JOB_TYPES
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        if job.job_type != ITEM_CREATED_JOB_TYPE {
            return Err(JobError::permanent("unsupported_job_type"));
        }
        if cancellation.is_cancelled() {
            return Err(JobError::retryable("job_cancelled"));
        }
        let payload: ItemCreatedJob = serde_json::from_value(job.payload.clone())
            .map_err(|_| JobError::permanent("invalid_item_created_payload"))?;
        self.check_requester(job, &payload).await?;
        tracing::info!(
            message = "demo item-created job handled",
            job_id = %job.id,
            item_id = %payload.item_id,
        );
        Ok(())
    }
}
```

With `--auth`, the payload names the user and the credential that asked for the job. `check_requester`
calls `recheck_credential`, and a job whose token or client grant ended is not done.

The error you return decides what happens next:

- `JobError::permanent` fails the job now. Its `failure_reason` becomes `permanent`.
- `JobError::retryable` schedules another attempt with exponential backoff.
- `JobError::retryable_after` uses the delay you pass, for example a provider's `Retry-After`.
- `JobError::deferred(message, delay)` puts the job back to pending after `delay` and gives the
  attempt back. Use it when the job is fine and a dependency is not, such as an open circuit. A job
  may defer `WorkerConfig::max_deferrals` times (100) for free. After that each deferral costs an
  attempt. For outbound calls, `egress_job_error` picks the deferral for you, see
  [outbound HTTP](outbound-and-limits.md#handle-failures-and-retries).

Pass a code as the message, such as `provider_unavailable`. The runner logs it:

| Outcome | Level | Message |
|---|---|---|
| The job fails for good | WARN | `job failed` |
| The job gets another attempt | INFO | `job attempt failed, the job runs again` |

Both lines have `job_kind`, `job_id`, `job_attempt`, `job_max_attempts` and `error_code`, and a retry has
`retry_in_ms`. The runner writes the line after the store recorded the outcome. Success, cancellation, a
free deferral and a release at shutdown write none.

`error_code` is the message only when it is lower-case snake case, starts with a letter and has at most
48 characters. For any other text it is `unclassified`, and the text is only in `last_error`. A text such
as `error.to_string()` can repeat a name or an address from the payload. Build a code from fixed words,
never from a value of a person.

The runner has codes of its own:

| Code | Cause |
|---|---|
| `job_timed_out` | The attempt took longer than `WorkerConfig::job_timeout`. |
| `panicked` | The handler panicked. |
| `lease_expired` | The worker of the last attempt died or lost the database. The next claim writes the line, with this code also when `last_error` holds another text. |
| `deferral_limit_reached` | The job used up its free deferrals, and this one cost an attempt. |
| `deferral_out_of_range` | The delay of a deferral ends past the last timestamp. |

A lease that expires while attempts are left writes no `job failed` line. The next claim runs the job again.

A database trigger can fail a job that is being cancelled. When the cancellation ran in a transaction of
the caller, as with `request_cancellation_by_key_in_transaction`, no line appears, because the store does
not see the commit.

`max_attempts` still caps retries. A job that runs out ends with `failure_reason` set to
`attempts_exhausted`.

A panic in the handler counts as a retryable failure with `last_error = 'panicked'`. The worker and its
other jobs keep running. The runner logs `job handler panicked` without the panic text, which can hold
user data. The panic hook of the process still prints that text to stderr. Handler state that a panic can
break, such as a `std::sync::Mutex`, stays broken for the next jobs. Return an error built with
`JobError::stopping_worker` when the handler finds it broken, so the worker drains and the process can restart.

If a test binary fails to compile with `queries overflow the depth limit`, the handler's future nests too
deeply inside the runner's. `cargo clippy` does not report it. Box the inner call, so the compiler
stops at the box:

```rust
Box::pin(self.release_overflow(job)).await
```

### Leases and side effects

A claim gives the worker a lease of `WorkerConfig::lease_duration`, 60 s by default. The runner
renews it every third of that while the attempt runs, so a long job keeps its lease. If the
process dies, the lease expires and another worker reclaims the job, which consumes an attempt.
If the database is unreachable until the lease expires, the runner drops the handler.
A lost lease logs a warning and counts in `worker_lease_expired_total`. Handlers therefore run more than once in some cases.
Send an idempotency key with every external side effect.

When the handler writes its result to the same database, commit the result and the job's
completion together:

1. Write the product rows in a transaction.
2. Call `complete_lease_in_transaction` with `cancellation.lease()`. It returns `false` if the
   lease is gone. Return `JobError::retryable` in that case.
3. Commit, call `cancellation.mark_completed_in_transaction()`, then return `Ok(())`.

Two methods check the same condition without completing the job:

- `check_lease_held_without_lock` fits the transaction above, also when it takes longer than one
  lease. The runner renews the lease meanwhile, and step 2 decides whether the result is written.
- `check_lease_held_in_transaction` locks the job's row until the transaction ends. Use it when a
  result commits before the job completes. No other worker can claim the job before that commit. The
  lock also holds up the renewal, so end the transaction well within one lease. The runner drops a
  handler whose lease ends, and its open transaction rolls back.

If the result commits in one transaction and the job completes in a later one, the job can run
again although its result exists. That happens when the lease expires or the process dies between
the two. The later completion then returns `false`. Look for an existing result at the start of the handler,
or give the result a unique key. To rule the case out, move the completion into the result's
transaction as in the steps above. The
[crate README](../../rust/crates/baukit-jobs/README.md#lease-checks-before-intermediate-writes)
has the code.

### Jobs that an agent started

A job can run hours after an AI assistant or an API token asked for it. Store three things in the
payload: the id of the account, `Caller::via` and `Caller::needed`. `needed` holds the permissions of the
access rule or the MCP tool that let the request in, so two routes with different permissions can start
the same kind of job. Do not write that list by hand.

Call `baukit_auth::client_grant::recheck_started_job` with them in the transaction that writes the
result, after the product's own statements and before an audit entry. It reads the grant or the token
again and holds its row. The stored list says what the start needed, never what is still allowed. A
permission that the user took away since then refuses the job.

When the check fails with anything but `RecheckError::Database` or `RecheckError::LimitReached`, roll back
and end the job as cancelled, not as failed with retries. After `LimitReached`, run the job again from
`resets_at`. For a mail or a call to another service, make the check in the transaction that claims the
send.

`Caller::needed` is `None` when no access rule matched or the rule names no permission. Refuse to start a
job for a token or a client then, as `requester` in the generated `credentials.rs` does. A session needs
no list, because nothing about it is checked again.

A job from a release that stored no list has `needed: None`. Such a job falls back to the `declared`
argument of `recheck_started_job`. Name there every permission that any route needs to start this kind of
job. The check then asks for all of them, so it can end an old job whose credential has only the one its
own route needed, and it lets no job through that lacks a right. Read the field with `#[serde(default)]`.
During a rollout, a worker of the older release ignores the field and checks what it checked before.

When the user limited the credential to [chosen objects](auth.md), the stored list does not say which ones. Name the
objects that the job writes to in `touched`, one `Touches` for each permission that the start needed. The check
compares them with the selection of this moment. A job that passes `&[]` is refused for such a credential with
`selection_unsupported`, and runs for every other one.

A job that needs a permission with `ask_first` is refused here. It belongs behind a
[pending action](../../rust/crates/baukit-auth/README.md#ask-the-user-first).

## Run the worker process

The generated `worker.rs` builds a `WorkerRunner` from a `PostgresJobStore`, the handler and a
`WorkerConfig`, and runs it under a `baukit_runtime::TaskSupervisor` with the process
`ShutdownToken` built from `worker_drain_budget`, which checks the drain timeout against
`release_reserve`, not the job timeout. On shutdown
the runner stops claiming and cancels running attempts. It waits until `release_reserve` (5 s)
before the drain deadline, then puts the unfinished ones back to pending without spending their
attempt. A store error does not stop the runner. It backs off up to 30 s and reports through
`WorkerRunner::store_health()`, which the generated readiness check reads. A panicking handler does not
stop it either. A panic while claiming does, and the supervisor then ends the process. The ops listener serves readiness from `WorkerRunner::ready`, which runs the claim
query with `LIMIT 0` and so catches a missing or incompatible table.

Every store operation ends after 35 s without an answer, a cleanup batch after 5 minutes, so a dropped connection does
not stop the runner. An enqueue that ends this way can have stored its job. Set an idempotency key and repeat the call. A
loop of your own needs such a limit too. The [baukit-runtime README](../../rust/crates/baukit-runtime/README.md#limits-for-database-waits)
has the helper and the limits of all background work.

The generated product reads these settings from the `worker` section of its config. The defaults
and checks live in `ProductConfig` in `backend/crates/<app>-bin/src/lib.rs`:

| Key | Default | Check |
|---|---|---|
| `worker.concurrency` | 4 | 1 to 64 |
| `worker.job_timeout_seconds` | 600 | above zero |
| `worker.poll_interval_milliseconds` | 250 | above zero |
| `worker.admin_token` | unset | not blank, turns on the requeue route |

Keep `worker.concurrency` below `database.max_connections` of the worker. A handler can hold a
connection for its whole run, and the runner needs one to renew the leases. Without it every lease
expires, and the jobs run again. An enqueue listener opens one more connection outside the pool. On a shared
cluster the chart gives a worker with a direct connection a pool of 5.

Set them with environment variables, for example `MY_PRODUCT__WORKER__CONCURRENCY=10`. The
[baukit-config README](../../rust/crates/baukit-config/README.md#layering) explains the prefix and
the layering. The other `WorkerConfig` fields, such as the retry backoff bounds, keep the crate
defaults in the generated worker. The worker raises `statement_timeout` on its own database
config to the job timeout, so long jobs are not cut off by the API's 29 s limit. Idle polling
starts at the poll interval and doubles up to `idle_poll_max` (5 s).

### Limit jobs per destination

`NewJob::concurrency_key(key)` tags a job, and `WorkerConfig::max_per_key` caps how many running
jobs share a key. It defaults to `None`, no limit. Jobs without a key are never limited. Give
every job that calls one slow provider the same key, so that provider cannot fill every runner
slot:

```rust,ignore
let job = NewJob::new("invoice.sync", payload, 5).concurrency_key("billing-provider");
```

### Requeue failed jobs

`PostgresJobStore::requeue_failed(job_type, ids)` puts failed jobs back to pending, at most 1000
ids per call. The generated worker serves it as `POST /admin/jobs/requeue` on the ops listener,
with the body `{"jobType": "<type>", "ids": ["<uuid>"]}` and the header
`Authorization: Bearer <worker.admin_token>`. The route stays off while `worker.admin_token` is
unset and allows 10 calls per 60 s per IP. Mount it with
`baukit_ops::jobs_admin::requeue_failed_jobs_router` on the operations router only, never the
public one. A requeued `identity.account.delete` job needs the baukit-erasure migration 0004, see
[Identity deletion jobs](#identity-deletion-jobs). A job whose dedupe key a pending or running job
holds stays failed and is missing from the result, also when that job arrives during the call. Calls
for one job type run one after the other.

### Split job types across deployments

`WorkerRunner` passes its handler's `job_types()` on every claim. Two deployments with disjoint
handlers can share one outbox. Give each its own `WorkerConfig.queue` label. A job type that no
running handler declares stays pending with zero attempts, and the queue-age gauge keeps rising
until a worker for it starts.

## Schedule recurring work

`FixedUtcInterval` computes whole-second UTC slots anchored at the Unix epoch. There is no cron
parser and no scheduler. Each run enqueues the next slot before it reports success:

- `next_slot(current, now)` returns the first boundary after both the current slot and the clock.
  A run delayed from 12:00 to 12:47 on an hourly interval schedules 13:00.
- Use `slot.identifier()` as the idempotency key and `slot.starts_at()` as `run_after`. A duplicate
  delivery computes the same key and gets the existing row back.
- Put the product write, the next enqueue and the lease completion in one transaction.
- Register the job with `WorkerRunner::with_recurring(RecurringJob::new(job_type, interval,
  max_attempts))` and call `enqueue_initial(store, now)` at startup. The runner then enqueues the
  next slot after a slot fails for good, so one failed run does not end the chain. It also checks
  every `queue_sample_interval` that a slot is waiting or running, and enqueues the next one if not.

The full handler body is in `templates/worker/docs/durable-jobs.md`, under "Enqueue a fixed
recurring slot". `FixedUtcJitter` spreads per-key jobs inside a slot without changing the slot
identifier. The tombstone purge in [data and sync](data-and-sync.md#purge-old-tombstones) uses
the same pattern.

## Cancel jobs with a domain change

`request_cancellation_by_key_in_transaction` and
`request_cancellation_by_key_prefix_in_transaction` cancel jobs in the caller's transaction. A
connection delete and the cancellation of its poll jobs then commit together. Pending jobs become
cancelled. Running jobs get a cancellation request, which the runner sees through
`JobCancellation`. Such a job does not run again: a retryable error, a timeout or a deferral ends it as
cancelled, also on its last attempt. A permanent error ends it as `failed`, so its error text stays
visible. Cancelling an identity deletion job ends it as `failed`, see
[identity deletion jobs](#identity-deletion-jobs). Cancelling a data subject job fails its export or
erasure with `data_subject_operation_failed`, and the person has to ask again.

## Clean up terminal jobs

`PostgresJobStore::cleanup_terminal_jobs` takes a `TerminalJobCutoffs` with separate cutoffs for
succeeded, cancelled and failed jobs, plus a batch size up to
`MAX_TERMINAL_JOB_CLEANUP_BATCH_SIZE`. One call deletes one batch and returns counts per status.
It never touches pending or running rows. The daily maintenance run calls it for succeeded and
cancelled jobs after the retention passed to `PostgresJobStore::purges`, 30 days in a generated
product. Failed jobs stay until you repair or delete them. The snippet for your
own call is in `templates/worker/docs/durable-jobs.md`.

Two builders on the store keep jobs out of cleanup:

- `retain_kinds` keeps every terminal job of those kinds. Use it when another component owns their
  cleanup. A `baukit-suite` product passes `&baukit_suite::SUITE_JOB_TYPES`.
- `retain_failed_kinds` keeps only the failed ones, for repair.

## One run for every purge

Every baukit crate with expiring tables exports `purges`, a list with one entry per table. The generated
`backend/crates/<app>-bin/src/maintenance.rs` merges the lists of the crates a product uses:

```rust,ignore
Purges::new()
    .with_all(baukit_auth::purges(pool))
    .with_all(PostgresJobStore::new(pool.clone()).purges(FINISHED_JOB_RETENTION))
    .with("exports", move |now| delete_old_exports(exports.clone(), now))
```

`baukit_ops::maintenance::Maintenance` runs the list. Each entry deletes one batch of 1000 rows and returns a
`PurgeBatch`, and the run repeats it until
none are left. When one fails, the others still run and the run reports a failure. A repeated run finds
nothing to delete.

With a worker, `WorkerJobHandler` runs the list as the daily job `retention.purge`, and a failed purge makes the
job retry. Without a worker, the chart's `maintenance` CronJob runs the `purge` binary, which prints one line
per table and exits with an error after a failed purge. The run counts
`maintenance_deleted_rows_total` and `maintenance_purges_total` by table. Prometheus does not scrape the
CronJob, so read its counts in the log.

The CronJob starts `/app/purge` in the API image, so `baukit.toml` builds the binary into it. `baukit check
maintenance` fails when the image lacks it:

```toml
[backend.image]
binaries = ["api", "purge", "migrate"]
runtime_binaries = [{ stage = "api", binary = "purge" }]
```

`BaukitMaintenanceStale` fires when no run of the worker succeeded for 50 hours, and
`BaukitMaintenancePurgeFailed` names a table whose last purge failed. For the CronJob,
`BaukitMaintenanceCronJobStale` and `BaukitMaintenanceCronJobFailed` read kube-state-metrics. They match a
CronJob whose name ends in `-maintenance`, as the chart names it. All four stay silent for a product without
the job and without the CronJob, and before a new installation has missed its first runs.

`without("table")` drops an entry, for example to add one with another retention. `baukit check
maintenance` fails for a table that expires and has no purge. To keep such a table, write the reason in
`baukit-check.toml`:

```toml
[maintenance.unpurged-tables]
api_tokens = "Support looks up revoked tokens for as long as the account exists."
```

Erasure operations and fences have no purge. A fence keeps an erased account from returning.
`client_grants` has none either. A revoked or expired grant keeps its client out until the account is
erased or the user reconnects the client.

## Identity deletion jobs

With `--auth`, the API process runs an `IdentityDeletionHandler` from `baukit-erasure` under its
own supervisor. The generated stores call
`retain_failed_kinds(&[baukit_erasure::IDENTITY_DELETE_JOB_TYPE])`, so a failed deletion stays in
the outbox for repair. Apply the same builder to any store you create for maintenance. Keep the
API deployed until pending identity deletion jobs finish. The [privacy guide](privacy.md) covers
erasure itself.

An operation is `failed` when no job will retry it, and the subject stays locked out until the
erasure completes. Repair the cause, then [requeue the failed job](#requeue-failed-jobs). The
`erasure_job_failed` trigger returns the operation to `pending` in the same transaction, and the
next attempt completes it. That needs the baukit-erasure migration
`POSTGRES_OPERATION_REQUEUE_MIGRATION_SQL` (0004). Without it the requeued job deletes the account
but fails again, because nothing completes a failed operation.

Cancelling the job does not cancel the erasure, because the profile is already gone. With the migration
`POSTGRES_CANCELLED_JOB_MIGRATION_SQL` (0007) the job and the operation end as `failed`, and the same requeue repairs
them. An attempt that is already running goes on, and the operation is `completed` if it deleted the account.

## Deploy the worker

The `baukit-app` chart has a `worker` block, off by default. The generated `deploy/values.yaml`
turns it on and points it at the worker image:

```yaml
worker:
  enabled: true
  image:
    repository: ghcr.io/<owner>/<product>-worker
    tag: "0.0.0-unset"
  command:
    - /app/worker
```

The chart defaults in `deploy/chart/baukit-app/values.yaml` set one replica, an ops port of 9090,
a 60 second termination grace period, and startup, liveness and readiness probes. The chart sets
`SHUTDOWN__DRAIN_TIMEOUT` to the grace period minus 15 s, 45 s by default, and fails to render
when that comes out zero or less. The drain must exceed `release_reserve` plus the 3 s flush
reserve, or the worker stops at startup with a `DrainBudgetError`. A job that runs longer than the
drain goes back to pending and runs again on another pod, so keep handlers idempotent. The worker gets no Redis access unless you set `worker.redis.enabled: true`.
`baukit generate dockerfile` builds the `worker` stage when `capabilities.worker` is true. See
[deploying](deploying.md) for images and releases.

## Captured requests

When a request that the `baukit-http` capture layer records enqueues a job, `PostgresJobStore` and
`MemoryJobStore` add the job id, type and payload to the request's cassette, with the payload
fields on the redaction list replaced by keyed hashes. An enqueue that returns an existing job
through deduplication adds nothing.

## Test against the in-memory store

The `test-support` feature adds `MemoryJobStore`, a `JobStore` in memory for unit tests of
services that enqueue or run jobs. `tests/adapter_vs_fake.rs` replays generated command streams
against it and the PostgreSQL store and fails on the first different result. Its doc comment lists
what it leaves out: concurrent claims, microsecond timestamps and duplicate ids. A store of your
own can run `check_job_store_conformance` from `baukit-test` (feature `job-conformance`).

## Watch it

The runner emits the worker metric families from section 2.4 of the
[telemetry spec](../platform/telemetry-spec.md). Worker metrics label the handler type
`job_kind`, because Prometheus uses `job` for the scrape target. Group worker queries by
`job_kind`.

The shared alert rules in `deploy/observability/alerts/baukit.rules.yml` have these worker alerts:

| Alert | Fires when, for 10 minutes | Runbook |
|---|---|---|
| `BaukitWorkerFailureRateHigh` | more than 10% of runs fail for a `job_kind` | [worker-failure-rate-high](../runbooks/app/worker-failure-rate-high.md) |
| `BaukitWorkerRetryStorm` | more than one retry per second for a `job_kind` | [worker-retry-storm](../runbooks/app/worker-retry-storm.md) |
| `BaukitWorkerQueueOldestAgeHigh` | `worker_queue_oldest_age_seconds` above 300 | [worker-queue-oldest-age-high](../runbooks/app/worker-queue-oldest-age-high.md) |
| `BaukitWorkerJobsFailed` | the failed count in `worker_queue_depth` grew in the last 15 minutes, fires at once | [worker-jobs-failed](../runbooks/app/worker-jobs-failed.md) |

`worker_queue_depth{status}` counts pending, running and failed rows, `worker_job_deferrals_total`
counts deferrals and `worker_lease_expired_total` counts lost leases.

A queue-age alert with no failures often means a job type that no deployed handler claims.

## Reference

- [Lease tables](lease-tables.md), for work that needs its own table
- [baukit-jobs README](../../rust/crates/baukit-jobs/README.md)
- [baukit-runtime README](../../rust/crates/baukit-runtime/README.md)
- [baukit-config README](../../rust/crates/baukit-config/README.md)
- [baukit-erasure README](../../rust/crates/baukit-erasure/README.md)
- [Migration: job deferrals and concurrency keys](../migrations/job-deferrals-and-concurrency-keys.md)
- [Template durable-jobs notes](../../templates/worker/docs/durable-jobs.md)
- [Generated worker process](../../templates/worker/backend/crates/__app__-bin/src/bin/worker.rs)
- [baukit-app chart README](../../deploy/chart/baukit-app/README.md)
- [Telemetry spec](../platform/telemetry-spec.md)
- [Worker alert rules](../../deploy/observability/alerts/baukit.rules.yml)
- [ADR 0020: durable jobs, outbox and leases](../adr/0020-durable-jobs-outbox-and-leases.md)
- [ADR 0021: job ownership keys for erasure](../adr/0021-job-ownership-keys-for-erasure.md)

## Check a multi-process run against the model

A product built with `BAUKIT_TRACE_VALIDATION=1` writes a JobLease trace from every api and worker
process. The generated `compose.yaml` of every backend product has a `trace` profile for this, with
auth, platform and MCP too:

```bash
export BAUKIT_TRACE_USER="$(id -u):$(id -g)"
docker compose --profile trace up -d --build
# drive the api, for example POST /items a few times, then let the workers drain the queue
docker compose --profile trace stop
docker compose run --rm trace-export
baukit models trace --collect .traces --models path/to/baukit/models
```

The profile builds `trace-api`, `trace-worker-1` and `trace-worker-2` with the arg, gives the workers
the ids `w1` and `w2` that the model uses (`[worker] worker_id`, overridden by `BAUKIT_TRACE_WORKER_1_ID`
and `BAUKIT_TRACE_WORKER_2_ID`), and mounts `BAUKIT_TRACE_HOST_DIR` (default `./.traces`) at
`BAUKIT_TRACE_DIR`. The trace services stay on the compose network and share the network namespace of
`trace-net`, which publishes their ports and, with auth, forwards its `localhost` Keycloak port to the
`keycloak` service, so `config/` applies unchanged. A short Java program in the Keycloak image does the
forwarding, because busybox `nc` needs `-e` for it, which starts a program per connection and which Falco
reports as remote code execution. A JobLease event that changed a row goes into the
`baukit_trace_events` table in the same transaction as the change, so a process killed after a commit
still leaves its line. The table exists only in trace builds, whose `migrate` binary creates it; no migration
adds it. `trace-export` writes it to `database.ndjson` in the trace directory, and the files hold only
the events that changed no row. A web product with auth runs the same check after its Playwright stack
specs: `E2E_TRACE_DIR` turns on the global teardown that runs `trace-export` and then
`baukit models trace --collect`. Every job event takes its `seq` from the `baukit_trace_seq` sequence
(`0017_baukit_jobs_trace_seq.sql` in the template), and the enqueuing process's Lamport clock travels
in the job's `tracestate` as `baukit=lc:<n>`, so the merged trace has one order across processes.

With auth, the trace build also turns on `baukit-auth/trace-validation`, and the api attaches
`SessionTrace::from_env("api")` to its browser session state, so every refresh the specs drive writes a
BffSessionFamily trace next to the JobLease ones. The generated realm turns on refresh-token reuse
detection (`revokeRefreshToken`), which is the IdP the model assumes.

`scripts/trace-e2e.sh fixture PARENT NAME` generates that product as `PARENT/NAME` with
`--backend --worker --web --auth oidc`, linked to this checkout's `rust/` and `typescript/`, installs
its web dependencies and builds `web/dist`, which the Playwright scenarios serve. It builds the CLI with an
empty `RUSTC_WRAPPER`, because a cached CLI build can still embed the old templates.

`scripts/trace-e2e.sh run FIXTURE OUT SCENARIO [REVERT]` drives one scenario against that product: `stack` (the Playwright stack specs),
`refresh-cancel` (`e2e/faults`: `scripts/idp_delay_proxy.py` holds Keycloak's answer to the first refresh grant for 6 s, past a 3 s API
request timeout, and the page then reloads until no refresh answers `503`), `two-workers`,
`worker-kill`, `pg-restart`, `f05` (two processes as `w1`, one holding a slow purge past its
lease), `sync` and `delete-during-sync`. The `sync` scenario signs in the realm's `test` user through the product's
`scripts/pkce-login.py` and has one device pull `GET /sync/items` one row a page while the owner
creates, renames and deletes items; the API writes the SyncPull trace. It sends one request at a
time, because the tracer logs a write after its commit and concurrent requests could log out of
order. `pg-restart` runs the same kind of device: it writes and pulls before the restart and
catches up after it, so JobLease and SyncPull both span the restart.

`delete-during-sync` runs `web/e2e/stack/sync.spec.ts` with one Playwright worker. Two devices of
one account pull with their own `deviceId`, then both pull and one keeps creating items while
`DELETE /me` erases the account.
The API reaches Keycloak's admin API through `scripts/idp_delay_proxy.py --bare-not-found-deletes`,
so every identity deletion gets a bare 404. The fixed deleter does not take that for a deleted
account, so the erasure ends `failed` and the spec runs with `E2E_ERASURE_STATE=failed`. A device
that pulls after the erase commits gets `resync_required` and starts over from revision 0, and
the SyncPull trace logs the erase as `Erase`. The
script holds the erase at a barrier: a statement trigger on `items` DELETE waits for an advisory
lock the script holds, so the erase stops after its `EraseLock` line. The script lets it go once a
create either waits for the subject lock (the fixed design) or commits a `RequestGuarded` line while
the erase holds that lock (F-42), and prints which one it saw. The scenario fails unless collect
accepts ErasureSaga, SyncPull and JobLease traces. It builds the trace images from a copy of `rust/`, runs the scenario, collects, prints the
accepted parts per model and removes the compose project. `REVERT` puts a fixed design back into that
copy only: `joblease-attempt` (JobLease_current.cfg, F-05, a lease
without its attempt and a runner without a local lease deadline), `bff-inline-refresh`
(BffSessionFamily_current.cfg), `erasure-any-not-found` (F-40, a deleter that takes a bare 404 for
a deleted account) or `erasure-lock-free-guard` (F-42, a request guard that reads the fence without
the subject lock). Each revert belongs to one scenario and one model, which the header of
`scripts/trace-e2e.sh` lists, and any other pair is a usage error. A revert builds from its own
`rust-REVERT` and `backend-REVERT` paths, so all variants share one image target cache
(`CARGO_TARGET_CACHE_PREFIX`) and compile only baukit and the product again.

The script removes the project's containers and volumes before it starts, because the database of a killed
run still holds that run's events. A command that fails in a scenario fails the scenario.

A model accepts every prefix of a legal trace, so collect cannot see that a trace lost its end. The script
checks that in three places:

- It compares the exported lines with the rows of `baukit_trace_events` before and after the export, and
  stops with exit 2 when lines are missing.
- A process that cannot write its trace file drops every later event. At the first one the file sink prints
  `baukit-trace lost events after an error` and the error to stderr. The script reads the logs of every
  traced process and stops with exit 2 when it finds that text.
- Each scenario names the events that end its traces, such as `Persist` twice for `suite-link` or one
  `Finish` for every page `sync` pulled. `closing_events` in the script lists them. Without them the run ends
  with exit 3. The browser specs of `stack` and `delete-during-sync` run side by side, so the number of their
  events varies. After them the script pulls one more page, and in `stack` it also signs in and refreshes that session. Each of
  the two must add a line to its trace. The sink drops every line after its first error, so a line that arrives
  proves that no earlier one is missing.

Every container, network, volume and image of a run has the label `dev.baukit.trace-e2e.product` with the
product's directory, and labels for the host and user, the directory's device and a lock file under
`~/.cache/baukit/trace-e2e-projects`, which a run holds until it ends. The start of each run removes what a
killed run left behind after its worktree was deleted: the objects of this host and user whose directory is
gone from its device and whose lock is free. It keeps the rest, such as objects of another host on a shared
Docker daemon, of a mount that is away, or without these labels. `docker ps --all
--filter label=dev.baukit.trace-e2e.product` lists such containers, to remove by hand. A reboot can change the
device number, so for a missing directory on another device the run prints this command.

Each scenario with a fault checks that the fault happened, and fails when it did not. `worker-kill` freezes `w1`
until it holds a lease before it kills it, then checks that another attempt finished that job.
`pg-restart` checks that PostgreSQL restarted with jobs still open, `f05` that the first process
resumed with an attempt it had lost and let it go, `two-workers` that both workers claimed jobs, and `refresh-cancel` and
`delete-during-sync` that the IdP proxy logged its fault.

The exit status names the result, and the last line repeats it as `result=`:

| Exit | Without a revert | With a revert |
|---|---|---|
| 0 | the scenario passed and collect accepted every trace | the fault happened and the revert's model rejected its event |
| 1 | the scenario failed or its fault did not happen | the same |
| 2 | usage or setup error, an incomplete export, a process that reported lost events, or collect gave no verdict | the same |
| 3 | a model the scenario needs has no accepted trace, or a trace lacks its closing events | the same, and collect rejected no trace |
| 4 | collect rejected a trace | collect rejected any trace but the expected one |
| 5 | not used | the scenario passed and collect accepted every trace |

Each revert has the event its model rejects first. In `f05` the resumed process either renews its lost
lease or completes the job first, whichever is due. In `refresh-cancel` the request deadline also limits
the IdP call of the inline refresh. If the call ends first, the next refresh sends the old token,
otherwise it backs off:

| Revert | Model | Event |
|---|---|---|
| `joblease-attempt` | JobLease | `Extend` or `Complete` |
| `bff-inline-refresh` | BffSessionFamily | `BackOff` or `IdpRefresh` |
| `erasure-any-not-found` | ErasureSaga | `Inline` |
| `erasure-lock-free-guard` | ErasureSaga | `RequestGuarded` |
| `membership-no-epoch` | MembershipCache | `FinishRead` |
| `suitelink-fresh-prepare` | SuiteLink | `ExchangeAtA` |

A rejection of another event, a trace that breaks the model's schema or a rejection by another model is
exit 4. The scenario records its fault apart from its later checks, which a revert may fail. The output
shows the record as `fault=`. A signal ends the run with 128 plus its number, after it ended its commands
and removed its containers.

A failed scenario leaves the service logs and the Playwright report in `OUT`. Services that do
not start leave their logs in `OUT/services.log`.

The browser of `stack`, `refresh-cancel` and `delete-during-sync` runs in its own network namespace, and
`scripts/loopback_relay.py` carries the API and Keycloak ports into it. On the host network Chromium aborts
its requests with `ERR_NETWORK_CHANGED` when any other process creates or removes a Docker network.

The gate steps `trace-suite-link`, `trace-web` and `trace-platform` run every scenario but `fixture-gate` and every revert through
`scripts/trace_e2e_suite.py`, one lane per step, and each prints a table. They are release-only steps: every
release and nightly run has them, and a change to the script, the models, the web e2e templates or the
traced crates selects all three. They share one `docker-heavy` slot. The logs and traces land in `.ci-gate/trace-e2e/`.
The Compose project of a run carries a hash of the product's directory, and the suite gives each lane a port
offset that is free on the host and holds a lock on it under `$XDG_CACHE_HOME/baukit/trace-e2e-ports`, so two
checkouts can run the step at the same time. A second suite with the same `--work` and lane stops at once. SIGINT and SIGTERM end the running scenarios and start no other.

`scripts/trace-e2e.sh platform-fixture PARENT NAME` generates the same product with `--platform` added. With
`--platform`, the trace build also turns on `baukit-suite/trace-validation`, and the `PostgresPlatformInbox`
writes SuiteInbox lines (`PreRead`, `Commit`, `Cancel`, `Purge`) into `baukit_trace_events`. The
`suite-peer-leaves` and `membership-cache` scenarios run against it. In `suite-peer-leaves` the API starts
in hub mode, and the baukit-suite example `suite_hub_stand_in` plays the hub on the host. It delivers six
signed `family.membership_changed` events with revisions 1 to 6 to `/platform/inbound`, one at a time 1.5 s
apart, and logs each `Send` into the product database before it posts. Once two events are acknowledged the
scenario kills the API and starts it again, and it fails unless at least one delivery failed while the API
was gone. The hub retries every 300 ms with a new delivery ID until each event has a receipt, then resends
the first event once, which the inbox answers as a duplicate. The scenario then backdates the receipts by 31
days and queues a `retention.purge` job, and the worker deletes them. Collect must accept a SuiteInbox
trace. There is no revert for this scenario, because no released inbox had a bug to put back. The golden
`models/SuiteInbox/traces/second_claim_applies_rejected_at_11.ndjson` covers the inbox without its duplicate
branch, and `model-traces` checks that it stays rejected.

`membership-cache` runs the baukit-suite example `membership_hub_stand_in` as both the hub and the
signed-in member. It removes the member while the API's hub read is in flight and delivers the signed
event before the read ends, so the API must not cache the stale role. Its revert is `membership-no-epoch`,
which stores the role without comparing the eviction epoch.

`scripts/trace-e2e.sh suite-link-fixture PARENT NAME` generates two platform products, `NAME` and
`NAME-peer`, and `scripts/suite_link_e2e.py overlay` adds suite linking to both. The `suite-link` scenario
runs them side by side, links the `test` user of one to the `test` user of the other, and sends two
completes for that one link at the same time. It locks the peer's code table until both completes wait
there, so both prepared before the peer answers either. Collect must accept a SuiteLink trace. Its revert
is `suitelink-fresh-prepare`, where every complete prepares its own link id.

The `fixture-gate` scenario runs against any backend fixture, with or without auth and workers. One
device pulls while the owner creates, renames and deletes items, and each create queues a job.
Collect must accept a SyncPull trace, and a JobLease trace when the product has workers.
`make platform-fixture-gate` runs it for both platform flavors and fails on a rejected trace, with
the first unmatched line in its output. It needs Java and the host ports the product's Compose file
binds (5432, 8080 and 8081).

`scripts/trace-e2e.sh backend-fixture PARENT NAME` generates a product with `--backend --worker`
only, and `scripts/trace-e2e.sh images FIXTURE REPOSITORY TAG` builds its images with the trace
feature. `make platform-e2e` deploys those images in the `postgres-failover` and `node-drain` suites
(`deploy/platform/e2e/README.md`).

A binary built with the arg refuses to start in staging and production, and `baukit check trace-build`
fails a Dockerfile or GitHub workflow that sets it to `1`.
