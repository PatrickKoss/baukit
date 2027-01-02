# Changelog

All notable changes to `baukit-jobs` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

### Fixed

- `spawn_enqueue_listener` wakes the runner each time it starts to listen, so a job queued just before that no longer waits for the next poll.

## [0.54.0] - 2026-12-31

### Breaking

- Job leases carry a claim number that only grows (`JobLease.claim` replaces `JobLease.attempt`, `Job.claims` is new, and `attempts` counts only retries). Work left over from a deferred, released or requeued attempt can no longer write the job after its next claim. Migration `0011_baukit_jobs_claims.sql` adds the column.

### Changed

- The runner cancels the attempt's `JobCancellation` when the handler returns an error or defers, so work the handler spawned learns that it must stop.

## [0.53.0] - 2026-12-29

### Added

- `JobError::log_cause` logs the error behind a code in one WARN line, `cause of a job error`, without a value of a row. For JSON that does not parse, it logs the kind of the error and the position.

### Changed

- `database_error_without_values` also names the table: `SQLSTATE 23505, table people, constraint one_per_email`. The function moved to `baukit_core::error_text`, and `baukit_jobs` still exports it.

### Fixed

- A worker whose drain timeout is not longer than `WorkerConfig::release_reserve` (5 s) releases a claim that commits after shutdown began. Before, it gave up on that claim at once, and the job stayed `running` until its lease expired and lost an attempt. The reserve now takes at most half of the drain timeout, so running attempts also get the other half to finish.
- The text of `StoreError::Database` and the log lines of the worker and of the enqueue listener name the SQLSTATE, table and constraint of a database error. Before, they showed PostgreSQL's message, which can repeat a value of a row. The source still holds that message.
- `is_database_outage` recognizes a database outage inside an error from `baukit_core::error_text::into_sqlx_error`.

## [0.52.0] - 2026-12-25

### Changed

- A failed job writes a log line. The runner writes one WARN `job failed` when a job fails for good, and one INFO `job attempt failed, the job runs again` for each retry, with `job_kind`, `job_id`, `job_attempt`, `job_max_attempts` and `error_code`, for a retry also `retry_in_ms`. A claim writes the same WARN with `lease_expired` for each job whose last lease expired, and `cancel` and `request_cancellation` for a job that a trigger fails in place of cancelling it. Success, cancellation, free deferrals and releases at shutdown write nothing. Before, the error was only in `last_error`.
- `error_code` is the message of the `JobError` when it is lower-case snake case of at most 48 characters, and `unclassified` otherwise. A message such as `error.to_string()` can hold personal data, so it stays in `last_error`.
- The texts that the crate writes to `last_error` are codes: `job_timed_out`, `deferral_out_of_range`, `deferral_limit_reached` and `lease_expired`. Before: `job timed out`, `deferral delay is out of range`, `deferral consumed the final attempt` and `worker lease expired after final attempt`. `egress_job_error` uses the code of the `EgressError` alone, without `outbound call failed: `. Change queries and tests that compare these texts.
- A panic of a `JobHandler` is a failed attempt that runs again, with `panicked` in `last_error`, and the worker goes on. Before, the panic ended `run` with `RunnerError::Task`. A handler that is unusable after a panic, for example because of a poisoned lock, returns an error with `JobError::stopping_worker` on its next attempt.
- The texts of `RunnerError::Task` and `StoreError::Task` no longer contain the text of a panic.
- `spawn_enqueue_listener` opens one connection of its own and takes no place in the pool. The pool can be one smaller. Count the connection in the limit of your database.

### Added

- `RecurringJob::with_key_prefix` puts a prefix in front of the slot identifier in each idempotency key. A product that queued its slots by hand under keys such as `<job type>:fixed-utc:<slot>` sets it before it moves to `WorkerRunner::with_recurring`. Without it, the slots that are already queued get a second row and run twice.
- `PostgresJobStore::check_lease_held_without_lock` checks the lease in a transaction that may last longer than one lease. Renewal and cancellation go on while it is open. Complete the job in the same transaction with `complete_lease_in_transaction`, and roll back when that returns `false`.

### Fixed

- `requeue_failed` no longer fails when another call requeues or enqueues a job with the same dedupe key at the same moment. The job whose key is taken stays failed, and the call requeues the others. Before, PostgreSQL refused the second job with a unique violation or a deadlock, and the call failed with a database error and requeued nothing. Calls for the same job type now run one after the other.
- An attempt whose completion commits while the worker gives up on it, at the job timeout or at a heartbeat, counts as a success in `worker_job_runs_total`. Before, the worker logged `worker lost the job lease before recording its outcome` and raised `worker_lease_expired_total`, although the job had succeeded and never ran again. The worker asks the new `JobStore::completed_by`, which has a default that answers `false`. A store that wraps another one forwards it.
- Two overlapping calls of `request_cancellation_by_key_prefix_in_transaction` or of `requeue_failed` can no longer deadlock. Each call locked its jobs in the order in which PostgreSQL found them, so two calls could each hold a job that the other one needed, and one of them failed with a database error. Both now lock their jobs in the order of the job ids.
- The worker goes on when PostgreSQL stops answering. Each call of the store ends after 35 seconds, and a purge batch after 5 minutes. After a `StoreError::Database` from `enqueue` the job can exist all the same, so set an `idempotency_key` when you repeat the call.
- The enqueue listener notices a dead connection. After a minute without a notification it asks the database, and after another 35 seconds without an answer it connects again. It also goes on after a panic.
- A deferral whose end lies past the last timestamp is a failed attempt. Before, it could panic and end the worker.
- A claim that ends expired jobs skips the rows that another transaction holds. Before, it waited for them, and its worker got no job meanwhile. A later claim ends the skipped rows.

## [0.51.4] - 2026-12-23

### Fixed

- A cancelled job no longer runs again after a failed attempt. When an attempt ended with a retryable error, a timeout or an exhausted attempt budget after `request_cancellation`, `record_failure` dropped the request, and the job went back to `pending` or ended `failed`. It now ends `cancelled`, and `worker_job_runs_total` counts `cancelled` instead of `retry` or `failure`. A permanent error still ends the job as `failed` with its error text.
- `JobStore::record_failure` returns `None` for a retryable failure of a job with a cancellation request, as `complete` and `release` already refuse such a job. `WorkerRunner` then calls `cancel`. Code that calls `record_failure` itself does the same, otherwise the job ends `cancelled` when its lease expires.
- A job whose code ended a lent transaction has its own error text, `code that was lent a transaction ended it`. Before, it read `the database client rejected a query or a row`, which hid the cause.
- A decimal with 16 or 17 digits keeps its exact value when a job payload is read from the database. Before, a build without `baukit-test` could read it one step off.

### Added

- `JobHandler::finishes_despite_cancellation` and `PostgresJobStore::complete_lease_despite_cancellation_in_transaction`, for work that cannot be undone: the attempt is not dropped on a cancellation request and can still record its success. The default stays `false`. A handler that wraps another one forwards the method.
- `MemoryJobStore::fail_cancelled`, `complete_despite_cancellation` and `owns_lease_despite_cancellation`, the same behavior for tests.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

- `is_database_outage` and `StoreError::is_database_outage` tell a PostgreSQL that serves nobody from a refused statement. `baukit-erasure`, `baukit-data-subject` and `baukit-suite` share this one list of error codes. A statement that PostgreSQL cancels at its `statement_timeout` is no outage.
- Breaking: `PostgresJobStore::purges` takes the time it keeps succeeded and cancelled jobs. Pass `FINISHED_JOB_RETENTION` for the 30 days of before. A product with another retention no longer replaces the entry `job_outbox` with its own closure.

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

- Fix: a recurring chain goes on after a worker dies on the last attempt of a slot, or after the next slot could not be stored. Every `WorkerConfig::queue_sample_interval` the runner checks each job passed to `with_recurring` and enqueues the next slot when no row of the type is pending or running. No restart is needed, and the current slot never runs a second time. Products change nothing. A handler that used to end a registered chain by not enqueuing the next slot must stop registering the job instead.
- Fix: cancelling a slot of a recurring job skips that one run. The chain goes on with the next slot without a restart, and `RecurringJob::enqueue_initial` steps over a cancelled slot as it does over a failed one.

## [0.46.0] - 2026-12-14

- `PostgresJobStore::purges` lists the purge of succeeded and cancelled jobs for the maintenance run. Failed jobs and retained kinds stay.
- `database_error_without_values` and `StoreError::without_values` describe a database error for a log: the SQLSTATE and the constraint, never a value of a row.

## [0.45.0] - 2026-12-13

- Breaking: `WorkerConfig::default().concurrency` is 4, down from 5. Five handlers that each held a connection left the runner none of a pool of 5, so it could not renew the leases, and the jobs ran again. Keep the concurrency below the pool size, and one lower still when the enqueue listener shares the pool.
- Fix: an error text with a NUL character no longer keeps a failed job running. PostgreSQL cannot store the character, so recording the failure failed and the job stayed leased until the lease expired. The store writes U+FFFD in its place.
- Fix: a claim that commits after `WorkerConfig::store_call_timeout` is no longer lost. The runner used to drop it, so the job stayed leased with no handler until the lease expired, and a job on its last attempt failed without a run. The runner now keeps the timed-out claim as its only one and runs the job once the claim commits. If less than a third of the lease is left, it releases the job with its attempt.
- Fix: a claim in flight at shutdown no longer delays the cancellation of running attempts until the drain budget is spent.
- Fix: a worker whose clock is behind the enqueuing pod's no longer fails `CHECK (updated_at >= created_at)` when it claims a recurring slot or cancels a fresh job. Every write to `job_outbox` sets `updated_at` to the later of its own time and `created_at`. `MemoryJobStore` does the same.

## [0.44.0] - 2026-12-12

- Upgrade note, since 0.43.0: the runner's future carries the clock type, so a `JobHandler` with deeply nested futures can fail to compile in a test binary with `queries overflow the depth limit`. `cargo clippy` does not report it. Box the handler's inner future as [the job guide](../../../docs/guide/jobs.md#write-the-handler) shows.
- `MemoryJobStore::delete`, `release_pending` and `owns_lease` let an in-memory erasure store delete a reserved job, return it to pending and check a lease inside its own unit of work.
- `MemoryJobStore::requeue_failed_at` requeues failed jobs like `PostgresJobStore::requeue_failed_at`.

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- Breaking: `WorkerRunner` gains a clock type parameter and `with_clock`, and claim, lease and requeue queries bind the clock's time instead of SQL `now()`. `NewJob::new_at` and `PostgresJobStore::requeue_failed_at` take the time. See `docs/migrations/clock-and-rng-ports.md`.
- `MemoryJobStore` (new feature `test-support`) is an in-memory `JobStore`. `tests/adapter_vs_fake.rs` holds it equal to the PostgreSQL store on generated command streams.
- Tests: the P-10 state machine runs on `proptest-state-machine`, so a failing run shrinks to the shortest operation sequence. Its JobLease traces keep the same format.
- Runtime assertions from `models/JobLease`: a claim checks `jobs.lease.attempts_bounded` and `jobs.lease.at_most_one_live` on the row it took, and an owned terminal write checks `jobs.lease.write_by_latest_attempt`. A failure increments `baukit_assertion_failures_total` and logs an error; it does not change the result.

## [0.42.0] - 2026-12-11

- `baukit-trace` is a required dependency without default features. Enqueue, claim, sweep, complete, cancel, fail and cancel requests emit a `JobLease` protocol span event in every build, with the attempt, counts and ownership flags as fields and `api` or `worker` as the node. Job and worker ids stay in the trace file.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

- The runner drops a handler when its lease expires while the store is unreachable. The handler used to keep running, so another slot could run the same job at the same time.

## [0.37.0] - 2026-12-03

- The trace table and sequence code moved to `baukit_trace::database`; the `trace-validation` feature enables `baukit-trace/postgres`. JobLease lines and `database_trace_lines` are unchanged.

- The runner's per-job future holds the handler future once. It awaited the attempt in two match arms, so a debug build carried two copies (a 64 KiB handler future grew to 135 KiB, now 67 KiB) and could overflow a 2 MiB test thread.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- Zero registration uses `increment(0)` and runs on every construction, with no process-wide guard.

- Breaking: add `migrations/0010_baukit_jobs_trace_seq.sql` and `POSTGRES_MIGRATION_0010_SQL`, which create the `baukit_trace_seq` sequence. With `trace-validation`, every statement that emits a JobLease event returns `nextval('baukit_trace_seq')` as the event's `seq`, enqueue stamps the Lamport clock into the job's `tracestate` and claim merges it. `enqueue_in_transaction` now emits `Enqueue` too. New `JobTrace` and `PostgresJobStore::with_trace` share one trace file across a process's stores. The feature now also turns on `baukit-telemetry/trace-validation`.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

- Breaking: add `migrations/0009_baukit_jobs_trace_context.sql` and `POSTGRES_MIGRATION_0009_SQL`, which add the nullable `job_outbox.trace_context` column. `NewJob::new` captures the current `traceparent`, `tracestate` and request id into the new `NewJob::trace_context` field, and `Job` gains `trace_context`. The runner runs each attempt in a new root span named `job {kind}` that links to the captured context and puts `request_id` back in scope.

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `JobStore` and `JobHandler::handle` return `impl Future + Send`, and `StoreFuture` and `JobFuture` are removed. Implement them with `async fn`. `WorkerRunner<H, S = PostgresJobStore>::new` takes `Arc<S>` and `Arc<H>` instead of `Arc<dyn ..>`, and `RecurringJob::enqueue_initial` takes `&impl JobStore`. See `docs/migrations/generic-ports.md`.
- `spawn_enqueue_listener` documents that `LISTEN` through transaction-mode PgBouncer misses notifications, which a Docker test against the pinned CNPG PgBouncer 1.26.1 shows. Give it a pool from `DatabaseConfig::listener_config()` with `database.listen_url` pointing at PostgreSQL directly.
- `JobError::stopping_worker()` marks a handler error that should stop the worker, and `JobError::stops_worker()` reads the mark. The runner records the attempt as it would without the mark (a retryable error consumes an attempt and backs off, a permanent error fails the job, a deferral defers it), and only after that store call returns does it start the same drain a shutdown starts. It then returns `Ok(())` from `run`. It also stops when recording the outcome fails. Before, a handler that had to stop the worker returned a retryable error after triggering shutdown, the drain released the attempt without counting it, and a job that always poisoned the worker never reached `max_attempts`. Errors without the mark are released during a drain as before.

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

- Add the `egress` feature with `egress_job_error`, which maps `EgressError::CircuitOpen` and `Saturated` to `JobError::deferred` and every other egress error to its retry class.
- Breaking: add `migrations/0005_baukit_jobs_deferrals.sql` and `POSTGRES_MIGRATION_0005_SQL`. Products must apply it before upgrading; `Job` gains `deferrals`.
- Breaking: `JobStore` gains `heartbeat`, `release(.., ReleaseReason, ..)` and `queue_depth`, and `oldest_pending_age` takes the runner's job types. The age now counts from `MIN(run_after)` of due pending rows of those types.
- Add `JobError::deferred(message, delay)`, `WorkerConfig::max_deferrals` (default 100) and `worker_job_deferrals_total{job_kind}`.
- The runner survives store errors: it logs, retries with jittered backoff capped at 30 s and exposes `WorkerRunner::store_health()` for readiness. Loop claims and queue samples are bounded by `WorkerConfig::store_call_timeout` (default 5 s) and fail with the new `StoreError::Timeout`. A lost lease is a warning plus `worker_lease_expired_total{queue}`. `RunnerError::LeaseLost` is removed.
- Running attempts renew their lease every third of `lease_duration`, which now defaults to 60 s and no longer has to exceed `job_timeout`.
- On shutdown the runner cancels attempts, waits until `release_reserve` before the drain deadline, then releases unfinished attempts without consuming an attempt. A claim that commits after shutdown began is released; one still running at that point is left to lease expiry. Shutdown releases do not count as deferrals.
- Add `worker_queue_depth{queue,status}`, sample queue gauges every `queue_sample_interval` (default 15 s), and count cancellations as `outcome="cancelled"`.
- Job retries and store-error backoff use full jitter from `baukit_resilience::Backoff`. `WorkerRunner::with_jitter` injects the jitter source.
- Breaking: add `migrations/0006_baukit_jobs_concurrency_key.sql` and `POSTGRES_MIGRATION_0006_SQL`, applied after 0005, then `0007_baukit_jobs_validate_checks.sql` (`POSTGRES_MIGRATION_0007_SQL`), which validates the 0005 and 0006 checks, and `0008_baukit_jobs_running_key_index.sql` (`POSTGRES_MIGRATION_0008_SQL`), which builds the running-key index concurrently outside a transaction. `NewJob::concurrency_key` and `WorkerConfig::max_per_key` limit running jobs per key, so one slow destination cannot fill every slot.
- New `RecurringJob` (`RecurringJobError`, `WorkerRunner::with_recurring`). The runner enqueues the next slot after a terminal failure, and `enqueue_initial` skips past a failed current slot, so a failed run no longer stops the chain.
- New `PostgresJobStore::requeue_failed` (`MAX_REQUEUE_BATCH_SIZE`) puts failed jobs of one type back to pending. `baukit-ops` serves it on the ops port.
- Idle polling backs off from `poll_interval` (250 ms) to `WorkerConfig::idle_poll_max` (5 s), and `cancellation_poll_interval` defaults to 2 s instead of 250 ms. Enqueue sends `NOTIFY` on `JOB_ENQUEUED_CHANNEL`, and `spawn_enqueue_listener` with `WorkerRunner::with_wakeup` (`JobWakeup`) wakes an idle runner early.

## [0.31.0] - 2026-11-26

### Changed

- Breaking: `JobStore::complete`, `record_failure` and `cancel` take a `&JobLease`, and every lease predicate checks the attempt. Removed `PostgresJobStore::complete_in_transaction` and `check_lease_in_transaction`; call `complete_lease_in_transaction(tx, cancellation.lease(), now)` and `check_lease_held_in_transaction(tx, cancellation.lease(), now)`. See `docs/migrations/job-lease-attempt.md`.
- The runner logs a failed attempt and keeps polling, and caps `retry_after` at `retry_max`.

### Added

- `complete_lease_in_transaction`, `check_lease_held_in_transaction`, `JobCancellation::lease` and `lease_predicate_holds`.

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

## [0.29.0] - 2026-11-23

- Require sqlx 0.9.1. sqlx-postgres 0.9.0 counted a transaction only after `BEGIN` returned, so a `begin()` future dropped mid-await left the server connection inside a transaction. The pool then handed that connection to the next borrower, whose statements ran inside it. 0.9.1 counts the transaction before sending `BEGIN`, and products resolve it through this crate's minimum.

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

## [0.28.6] - 2026-11-22

## [0.28.5] - 2026-11-22

## [0.28.4] - 2026-11-19

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

## [0.28.0] - 2026-11-17

- BREAKING: chrono is replaced by jiff 1.0. `Job` and `NewJob` timestamps, `NewJob::run_after`, `TerminalJobCutoffs` (`succeeded_before`, `cancelled_before`, `failed_before`), `FixedUtcInterval::slot_at`, `next_slot` and `FixedUtcSlot::starts_at` use `jiff::Timestamp`. See the type mapping in `cli/CHANGELOG.md`.

## [0.27.4] - 2026-11-17

## [0.27.3] - 2026-11-17

## [0.27.2] - 2026-11-17

## [0.27.1] - 2026-11-17

## [0.27.0] - 2026-11-17

## [0.26.7] - 2026-11-17

## [0.26.6] - 2026-11-17

## [0.26.5] - 2026-11-17

## [0.26.4] - 2026-11-16

## [0.26.3] - 2026-11-16

## [0.26.2] - 2026-11-16

## [0.26.1] - 2026-11-16

## [0.26.0] - 2026-11-16

## [0.25.2] - 2026-11-13

## [0.25.1] - 2026-11-13

## [0.25.0] - 2026-11-13

## [0.24.0] - 2026-11-12

## [0.23.0] - 2026-11-12

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

- Fix `WorkerRunner::run` reusing one timestamp for every claim in a poll loop. A job enqueued during the loop could be claimed with `updated_at` before its `created_at`, which violates the outbox check. Each claim now takes a fresh time.

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

- Add `PostgresJobStore::enqueue_deduplicated` and
  `enqueue_deduplicated_in_transaction` to share a key only while a job is
  pending or running. Existing idempotency behavior stays unchanged.
- Add `enqueue_pending_deduplicated` and
  `enqueue_pending_deduplicated_in_transaction` for one pending follow-up while
  another job runs. Claiming clears the pending key so retries cannot collide
  with a follow-up. The two deduplication modes use independent keys.
- Breaking: add public `Job::dedupe_key` and `Job::pending_dedupe_key` fields.
  Custom stores and tests that construct `Job` must set them, usually to `None`.
  Keep `Job` constructible for custom `JobStore` implementations. Enqueue and
  claim now require migration 0004, including calls to existing methods,
  because returned jobs include both columns.
- Add `migrations/0004_baukit_jobs_active_deduplication.sql` and
  `POSTGRES_MIGRATION_0004_SQL`. Products must copy it as a new ordered
  migration before upgrading the store. Worker and authenticated
  backend templates include it as migration 0007.
- Document migration 0004 deployment order in the upgrade skill and backfill
  only the newest legacy pending row per key in the adoption example.

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

## [0.10.19] - 2026-10-11

- Keep polling a job's handler and timeout while its cancellation query waits
  for a database connection.

## [0.10.18] - 2026-10-11

- Drop the handler future before recording timeout or cancellation outcomes.
  This releases handler-owned transactions so their job row locks cannot
  deadlock the runner's update.

## [0.10.17] - 2026-10-11

- Add `FixedUtcJitter` and `FixedUtcInterval::run_at` for stable per-key,
  whole-second offsets that stay inside their UTC slot, including at fraction
  `1.0`. Slot identifiers and progression stay unchanged.
- Add transaction cancellation by exact idempotency key or literal key prefix,
  scoped to a job type, with pending and running counts.
- Add `PostgresJobStore::check_lease_in_transaction` to check lease ownership
  without completion and hold the row lock through the caller's transaction.
  It shares the completion predicate. No schema migration is needed.

## [0.10.16] - 2026-10-11

## [0.10.15] - 2026-10-11

## [0.10.14] - 2026-10-11

## [0.10.13] - 2026-10-10

## [0.10.12] - 2026-10-10

## [0.10.11] - 2026-10-10

## [0.10.10] - 2026-10-10

- Add `PostgresJobStore::retain_kinds` to keep succeeded, cancelled and failed
  jobs out of generic cleanup when another component owns their retention.
  It can be combined with `retain_failed_kinds` for failures that need repair.

## [0.10.9] - 2026-10-10

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

## [0.10.3] - 2026-10-08

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

## [0.10.0] - 2026-10-08

- Accept `&mut PgConnection` in `enqueue_in_transaction` so callers can share their domain transaction. Existing `Transaction` callers use deref coercion.

## [0.9.0] - 2026-10-07

## [0.8.0] - 2026-10-07

## [0.7.4] - 2026-10-06

## [0.7.3] - 2026-10-05

- Finish claim, enqueue, and readiness transactions in owned tasks when callers cancel. Abandoned claims recover after lease expiry.
- Allow terminal cleanup to retain failed job kinds for repair. Generated OIDC workers retain identity deletion failures.

- Use `job_kind` for worker metrics so Prometheus keeps the handler type separate from the scrape job. Update worker dashboards, recording rules, and alerts.

- Remove the extra blank line at the end of the published jobs migration so copied migrations pass git diff --check.

## [0.7.2] - 2026-10-04

## [0.7.1] - 2026-10-04

## [0.7.0] - 2026-10-04

### Changed

- Use caret requirements for third-party Rust dependencies so products can take compatible
  updates. Keep Baukit crate versions exact.

### Fixed

- Select aws-lc-rs for sqlx TLS so rustls has one crypto provider. Products
  must use sqlx `tls-rustls-aws-lc-rs` instead of `tls-rustls`, including dev
  dependencies, and disable the `ring` default in testcontainers and
  testcontainers-modules.

## [0.6.0] - 2026-10-02

## [0.5.2] - 2026-09-30

## [0.5.1] - 2026-09-29

## [0.5.0] - 2026-09-28

### Changed

- **Breaking:** `JobStore::claim` takes a `job_types: &[&str]` argument after
  `worker_id` and claims only pending rows or expired leases whose `job_type` is
  in that set. An empty set, or a blank or overlong entry, returns
  `StoreError::InvalidInput`. Custom stores must add the parameter and apply the
  filter; direct callers of `PostgresJobStore::claim` must pass the types they
  handle.
- `WorkerRunner` passes its handler's `job_types()` to every claim. Runners with
  disjoint handlers can share one outbox. A type that no running handler
  declares stays pending and shows in `worker_queue_oldest_age_seconds`.
- `JobStore::ready` on `PostgresJobStore` probes the filtered claim shape.

### Added

- Added `migrations/0003_baukit_jobs_claim_by_type.sql` and
  `POSTGRES_MIGRATION_0003_SQL`, which rebuild `job_outbox_claim_idx` on
  `(job_type, run_after, created_at, id)` for pending rows.

### Migration

- Add the 0003 migration after the existing baukit-jobs migrations. Without it,
  claims stay correct but scan pending rows of other types.
- A worker whose handler did not declare every type it expected to run now
  leaves the undeclared types pending. Add them to `job_types()` or start a
  runner whose handler declares them.

## [0.4.0] - 2026-09-12

## [0.3.0] - 2026-09-04

### Added

- Added bounded `PostgresJobStore::cleanup_terminal_jobs` deletion with separate
  succeeded, cancelled, and failed cutoffs and committed per-status counts.
- Added fixed whole-second UTC slot calculation and canonical idempotency
  identifiers for self-enqueuing recurring jobs.

### Migration

- No schema migration is needed. Terminal cleanup is a concrete PostgreSQL
  store method, so existing `JobStore` implementations remain compatible.
- Existing recurring jobs can replace local UTC rounding and slot-key code.
  Pass the current payload slot and the handler clock to `next_slot`, use the
  returned boundary as `run_after`, and use its identifier as the idempotency
  key. Keep interval and catch-up choices in the application.

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

## [0.1.2] - 2026-09-01

## [0.1.1] - 2026-09-01

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-jobs`.
