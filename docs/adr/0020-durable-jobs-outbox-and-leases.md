# ADR 0020: Durable jobs run from a PostgreSQL outbox with attempt-bound leases

## Status
Accepted, 2026-11-27.

## Context
Work that must survive a crash, such as event delivery, erasure steps and provider pulls, needs to commit with the domain write and run at least once. A separate queue cannot join the domain transaction.

A lease by worker id alone was not enough. Two runner slots share one worker id. After a lease expired and a sibling slot reclaimed the job, the stale slot could still complete it.

## Decision
`baukit-jobs` stores jobs in `job_outbox`. Products copy its migrations in order and enqueue in the domain transaction. `PostgresJobStore::claim` picks one row with `FOR UPDATE SKIP LOCKED`, increments `attempts` and `claims`, and sets `locked_by` and `locked_until`. See the [crate README](../../rust/crates/baukit-jobs/README.md).

Every terminal write takes a `JobLease` (`job_id`, `worker_id`, `claim`), built with `JobLease::of`. The lease predicate requires `status = 'running'`, the worker, a live `locked_until` and `claims = $claim`. `claims` only grows, so no two claims of a job share a lease. `attempts` counts retries: a release that gives the attempt back lowers it, and a requeue sets it to zero. `complete`, `record_failure`, `cancel`, `complete_lease_in_transaction`, `check_lease_held_in_transaction` and `check_lease_held_without_lock` all use it. `check_lease_held_in_transaction` locks the row, so no other worker claims the job before a result commits that is completed later. The lock also blocks the runner's renewal. A transaction that may outlast one lease uses `check_lease_held_without_lock` and completes the job itself. A failed predicate is `LeaseLost`. `request_cancellation` cancels pending jobs and flags running ones, and the runner polls `cancellation_requested`. `complete`, `release` and a retryable `record_failure` refuse a job with a cancellation request, and the runner then calls `cancel`.

## Enforced by
- `JobStore` signatures take `&JobLease`, so the compiler rejects calls without a claim number.
- TLA+ model [M-02 JobLease](../../models/JobLease/README.md): `JobLease.cfg` must pass and `JobLease_current.cfg` must violate `WriteByLatestAttempt`. `JobLease_lost_claim_current.cfg` must violate `EveryAttemptReceived` and `JobLease_check_locks_current.cfg` must violate `RunEnds`. `JobLease_attempt_fence_current.cfg` must violate `WriteByLatestAttempt` and `JobLease_requeue_resets_current.cfg` must violate `OneTerminalWritePerLease`. Gate step `models`.
- `stale_attempt_never_holds_the_lease` in `rust/crates/baukit-jobs/src/lease.rs`, and `stale_attempt_of_the_same_worker_loses_the_lease` and `sql_lease_predicate_agrees_with_the_mirror` in `rust/crates/baukit-jobs/tests/postgres_lease.rs`.
- `rust/crates/baukit-jobs/tests/postgres_lease_after_claim.rs`: a lease from before a release or a requeue writes nothing.
- `succeeded_jobs_were_completed_by_their_latest_attempt` in `rust/crates/baukit-jobs/tests/postgres_state_machine.rs`. Gate step `rust-tests`.

## Consequences
Products get transactional enqueue and at-least-once execution. Handlers must be idempotent. Custom `JobStore` implementations must carry the attempt.

## History
- 2026-11-25, `db073118`: leases bound to the claimed attempt.
- 2026-11-26, `a173747a`: the attempt-agnostic `complete_in_transaction` and `check_lease_in_transaction` removed.
- 2026-12-22: `check_lease_held_without_lock` for transactions that outlast one lease, because the lock of the other check blocks the runner's renewal.
