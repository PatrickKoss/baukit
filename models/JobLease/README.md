# M-02 JobLease

One `job_outbox` row, three runner slots (two share worker id `w1`, one belongs to `w2`), lease expiry and
cancellation. Settles F-05.

## What maps to what

| Model | Code (`rust/crates/baukit-jobs/src/store.rs`) |
|---|---|
| `Claim` | `claim`: the candidate CTE and `attempts = attempts + 1`, `locked_by`, `locked_until` |
| `Sweep` | the two sweeps at the top of `claim` (expired and cancel requested, expired and exhausted) |
| `Expire` | time passing `locked_until` while a handler stalls |
| `Owns` | `owned_lease_predicate`: `status = 'running' AND locked_by = $2 AND locked_until > $3` |
| `CompleteOwns` | `Owns` plus `cancel_requested_at IS NULL`, the extra condition `finish_on` adds for a success |
| `Complete`, `Fail`, `Cancel` | `complete`/`finish_on`, `record_failure`, `cancel`; a failed predicate is `LeaseLost` in `runner.rs` |
| `RequestCancel` | `request_cancellation` (`cancellation_assignments`) |

Fixed design: `Owns` also requires `attempts = <the slot's attempt>`, the attempt number in every terminal
write predicate.

## Properties

- `WriteByLatestAttempt`: every owned write came from the attempt that holds the lease ("succeeded implies
  completed by the latest attempt", applied to every terminal write).
- `OneTerminalWritePerLease`: at most one terminal write per attempt number.
- `AttemptsBounded`: `attempts <= max_attempts`.
- `PendingEventuallyClaimed` (liveness): `status = pending ~> status # pending`, under weak fairness on
  "some idle slot claims" and on each slot finishing its attempt. Expiry and cancellation are not fair.

## Configs

| Config | Expect |
|---|---|
| `JobLease.cfg` | pass (fixed predicate) |
| `JobLease_current.cfg` | violation of `WriteByLatestAttempt` |

`MaxAttempts = 3`.

## Counterexample on today's code

Slot s1 (worker w1) claims the job as attempt 1. Its lease expires while the handler stalls. Slot s2, same
worker id, reclaims it as attempt 2. s1 wakes up and calls `complete`: `locked_by = w1` and the lease is
live (s2's lease), so the write succeeds and the job is marked succeeded while attempt 2 still runs.

## Trace validation

`JobLeaseTrace.tla` checks a trace of one job against the model; `JobLeaseTrace.cfg` uses the fixed
design with the model's constants. Worker ids in a trace must be the model's: `w1` (slots s1 and s2) and
`w2` (slot s3). The spec picks the slot that belongs to the logged worker and runs the logged attempt.

### Events

The store emits each event once its statement has committed, from the row that statement returned
(`RETURNING`), never from a second read that could see a later state. `owned` is the store's answer to
the owned-lease predicate: a returned row is `true`, none is `false`. `node` is the worker id, or `api`
for enqueue and cancellation requests.

`TraceSchema` in `JobLeaseTrace.tla` enforces these key sets: every `args` key listed is required, a
`state` key may be left out, and any other key makes the line `invalid` (see ../README.md). `locked_by` is
`none` when the column is NULL, the model's `None`.

| Event | Model action | Emitted in (`rust/crates/baukit-jobs/src/`) | `args` | `state` |
|---|---|---|---|---|
| `Enqueue` | trace spec `IsEnqueue`: a fresh row once the last one is terminal | `store.rs` `enqueue`, after commit, when the row was created | none | `attempt` (0), `status` (`pending`) |
| `Claim` | `Claim(s)` | `store.rs` `claim_with_key_limit`, after commit, from the `TAKE_SQL` row `store/claim.rs` `claim_on` returned | `attempt`, `worker` | `attempt`, `lease_live` (`locked_until > now`), `locked_by`, `status` |
| `Sweep` | `Sweep` | `store.rs` `claim_with_key_limit`, after commit and before `Claim`, once per row `RECLAIM_CANCELLED_SQL` or `FAIL_EXPIRED_FINAL_SQL` returned | none | `attempt`, `locked_by`, `status` (`cancelled` or `failed`) |
| `Complete` | `Complete(s)` | `store.rs` `complete`, from the row `store/lease.rs` `finish_on` returned | `attempt`, `owned`, `worker` | `attempt`, `locked_by`, `status` (`succeeded`) when owned, else empty |
| `Fail` | `Fail(s, retry)` | `store.rs` `record_failure`, from its `RETURNING` row | `attempt`, `owned`, `retry`, `worker` | `attempt`, `locked_by`, `status` (`pending` or `failed`) when owned, else empty |
| `Cancel` | `Cancel(s)` | `store.rs` `cancel`, from the row `finish_on` returned | `attempt`, `owned`, `worker` | `attempt`, `locked_by`, `status` (`cancelled`) when owned, else empty |
| `RequestCancel` | `RequestCancel` | `store.rs` `request_cancellation`, once per row its update returned | none | `attempt`, `cancel_requested`, `locked_by`, `status` (`cancelled` for a pending row, `running` otherwise) |
| none | `Expire` | no emission point: time passes `locked_until` | | |

`Expire` is the silent action: before every line the trace spec may take one `Expire` step or none.
`state` logs only what the model tracks. `locked_until` appears as `lease_live` on `Claim`, the one event
where the model sets `leaseLive`; the terminal writes clear the column, while the model leaves `leaseLive`
alone once the row is terminal. `Sweep` leaves out `cancel_requested`: the sweep clears the column, but the
model keeps `cancelReq` so a holder that saw the request can still log its refused `Cancel`.

Not emitted:

- `complete_lease_in_transaction` and the two `request_cancellation_by_key*_in_transaction` methods run
  in the caller's transaction, and the store cannot see whether it commits. A test that writes traces
  must use the pool methods.
- `heartbeat` (extends `locked_until`), `release` (deferral, which can lower `attempts`),
  `requeue_failed`, `cleanup_terminal_jobs`, the deduplicating enqueues and the read-only
  `check_lease_held_in_transaction`. The model has no matching action, so a paired test must not call them.

A silent expiry can explain any `owned: false`, so the spec rejects a refused write only when a later
line needs the lease still live. An `owned: true` line gets no such slack, which is the F-05 case.

`finish_on` for `Complete` adds `cancel_requested_at IS NULL` to the owned-lease predicate. The model
has the same condition as `CompleteOwns`: once a cancellation is requested, the holder's `Complete` is
refused, and a trace that logs it as owned is rejected (`complete_after_cancel_request_rejected_at_3`).
A repeated cancellation request on a running row only moves `cancel_requested_at`, so `RequestCancel` on
a row that already has one is a stutter step.

### Golden traces

| File | Expect | Shows |
|---|---|---|
| `traces/retry_then_reclaim.ndjson` | accepted | a retry, a claim by `w2`, a reclaim by `w1` after a silent expiry, the stale `w2` write refused |
| `traces/cancel_running.ndjson` | accepted | a cancel request on a running job, then the holder cancels |
| `traces/sweep_after_expiry.ndjson` | accepted | a cancel request, expiry, the sweep cancels, the late holder is refused |
| `traces/retry_then_reclaim_truncated.ndjson` | accepted | the first four lines of `retry_then_reclaim`: a valid prefix is a valid trace |
| `traces/retry_then_reclaim_extra_line_rejected_at_7.ndjson` | rejected at 7 | `retry_then_reclaim` plus a second owned completion: one bad trailing line rejects the file |
| `traces/stale_attempt_completes_rejected_at_3.ndjson` | rejected at 3 | F-05: attempt 1 completes after the same worker id reclaimed the job as attempt 2 |
| `traces/claim_skips_attempt_rejected_at_1.ndjson` | rejected at 1 | the first claim logs attempt 2 |
| `traces/misspelled_state_key_invalid_at_2.ndjson` | invalid at 2 | `retry_then_reclaim` with `stauts` for `status` |
| `traces/unknown_args_key_invalid_at_1.ndjson` | invalid at 1 | a Claim with an extra `node` arg |
| `traces/missing_owned_invalid_at_3.ndjson` | invalid at 3 | a Cancel without the required `owned` arg |
| `traces/complete_after_cancel_request_rejected_at_3.ndjson` | rejected at 3 | the holder's `Complete` is logged as owned after a cancellation request |
| `traces/p10_seed4_stale_fail_rejected_at_31.ndjson` | rejected at 31 | F-05 from the real store: P-10 seed 4 with the attempt number removed from the lease predicates. Attempt 1 of `w1` records a failure after a sibling slot reclaimed the job as attempt 2 |

With `Design = "current"` the F-05 trace is accepted, which shows the rejection comes from the attempt
number in the owned-lease predicate.

## Paired tests

P-10 (`rust/crates/baukit-jobs/tests/postgres_state_machine.rs`, jobs state machine on PostgreSQL) uses
the model's slots: two with worker id `w1`, one with `w2`, and `max_attempts = 3`. It runs up to 16 jobs
one after another per seed; the slots drop their leases before the next `Enqueue`. With the
`trace-validation` feature and `BAUKIT_TRACE_DIR` set, each of its eight seeds writes
`JobLease/postgres_state_machine-<seed>.ndjson`, and `make model-traces` checks all eight.

The F-05 golden comes from that test. With `attempts = $5` replaced by a predicate that is always true
in `owned_lease_predicate` and `record_failure`, P-10 still passes, because its assertion only looks at
completions, while trace validation rejects seed 4 at line 31: a stale `Fail` the store reported as owned.

K-17 (`lease_predicate_holds`) mirrors the SQL predicate.
