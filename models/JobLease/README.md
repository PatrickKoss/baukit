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

Each event is emitted once its statement has committed, with what the statement itself can see. TV-5
adds the emission points named here. `owned` is the store's answer to the owned-lease predicate: one row
updated (or returned) is `true`, none is `false`.

`TraceSchema` in `JobLeaseTrace.tla` enforces these key sets: every `args` key listed is required, a
`state` key may be left out, and any other key makes the line `invalid` (see ../README.md).

| Event | Model action | Emit in (`rust/crates/baukit-jobs/src/`) | `args` | `state` |
|---|---|---|---|---|
| `Claim` | `Claim(s)` | `store/claim.rs` `claim_on`, from the `TAKE_SQL` row it returns | `attempt`, `worker` | `attempt`, `locked_by`, `status` (`running`) |
| `Complete` | `Complete(s)` | `store/lease.rs` `finish_on` with `JobStatus::Succeeded` (`complete`, `complete_lease_in_transaction` in `store.rs`) | `attempt`, `owned`, `worker` | `status` (`succeeded`) when owned, else empty |
| `Fail` | `Fail(s, retry)` | `store.rs` `record_failure`, from its `RETURNING status` | `attempt`, `owned`, `retry`, `worker` | `status` (`pending` or `failed`) when owned, else empty |
| `Cancel` | `Cancel(s)` | `store/lease.rs` `finish_on` with `JobStatus::Cancelled` (`cancel` in `store.rs`) | `attempt`, `owned`, `worker` | `status` (`cancelled`) when owned, else empty |
| `RequestCancel` | `RequestCancel` | `store.rs` `request_cancellation`, `request_cancellation_by_key_on`, `request_cancellation_by_key_prefix_on`, once per row the update changed | none | `cancel_requested`, `status` (`cancelled` for a pending row, `running` otherwise) |
| `Sweep` | `Sweep` | `store/claim.rs` `claim_on`, once per row `RECLAIM_CANCELLED_SQL` or `FAIL_EXPIRED_FINAL_SQL` changed | none | `status` (`cancelled` or `failed`) |
| none | `Expire` | no emission point: time passes `locked_until` | | |

`Expire` is the silent action: before every line the trace spec may take one `Expire` step or none.

The emission points need small changes in TV-5. `request_cancellation` and the two sweeps do not return
rows today, so they need `RETURNING id, status` to know which job changed and how. `finish_on` reports
only whether a row changed, which is all `Complete` and `Cancel` log.

Not modelled, so not logged: `heartbeat` (extends `locked_until`), `release` (deferral, which can lower
`attempts`), `requeue_failed`, `cleanup_terminal_jobs`, the enqueue functions (the model starts with one
pending row) and the read-only `check_lease_held_in_transaction`. A paired test that writes traces must
not call them, or the model needs the matching actions first.

A silent expiry can explain any `owned: false`, so the spec rejects a refused write only when a later
line needs the lease still live. An `owned: true` line gets no such slack, which is the F-05 case.

One known gap between model and code: `finish_on` for `Complete` adds `cancel_requested_at IS NULL` to the
owned-lease predicate, and the model's `Owns` does not. After a cancel request the code refuses the
holder's `Complete` while the model lets it succeed. The trace spec explains the refusal as an expiry and
accepts the trace, so this gap hides instead of failing. TV-5 should add the condition to the model.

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

With `Design = "current"` the F-05 trace is accepted, which shows the rejection comes from the attempt
number in the owned-lease predicate.

## Paired tests

P-10 (jobs state machine on Postgres, several slots sharing one worker id) and K-17 (`lease_predicate_holds`
mirror of the SQL predicate).
