# M-02 JobLease

One `job_outbox` row, three runner slots (two share worker id `w1`, one belongs to `w2`), lease expiry and renewal,
cancellation, and the row lock a handler's open transaction can hold. Settles F-05.

## What maps to what

| Model | Code (`rust/crates/baukit-jobs/src`) |
|---|---|
| `Claim` | `store/claim.rs` `claim_on`: the candidate and `attempts = attempts + 1`, `claims = claims + 1`, `locked_by`, `locked_until` |
| `StopWaiting` | `runner.rs` `claim_one`: `store_call_timeout` passes while the claim is in flight, and `ClaimInFlight` keeps it |
| `LateClaim`, `LateClaimEmpty` | that claim commits after the timeout, or finds no job or fails |
| `Sweep` | the two sweeps at the top of `claim_on` (expired and cancel requested, expired and exhausted). They skip a locked row, which is a stutter step, and a later claim ends the job |
| `Expire` | time passing `locked_until` while a handler stalls |
| `Owns` | `owned_lease_predicate!` in `store/lease.rs`: `status = 'running' AND locked_by = $2 AND locked_until > $3`, and `claims` is the claim number of the lease; `lease_predicate_holds` in `lease.rs` mirrors it |
| `Check`, `CommitResult` | `check_lease_held_in_transaction`: the handler writes a result under the row lock (`work` is `short`) and commits it before the job completes. A handler that completes in that transaction is `Check` and `Complete` |
| `CheckWithoutLock` | `check_lease_held_without_lock`: the handler begins work that outlasts the lease it checked (`work` is `long` up to the first renewal), and `Complete` writes the result in the same transaction |
| `Extend` | `heartbeat`, which `renew_lease_until_lost` in `runner/attempt.rs` calls every third of the lease on its own connection. A refused renewal ends the attempt |
| `rowLock` | the row lock of a handler's open transaction. Renewal and cancellation wait for it, and the claim and its sweeps skip the row |
| `CompleteOwns` | `Owns` plus `cancel_requested_at IS NULL`, the extra condition `finish_on` adds for a success |
| `FailOwns` | `Owns`, and for a retryable failure `cancel_requested_at IS NULL`, the extra condition of `record_failure` |
| `Release(s, FALSE)` | `release_on` with `Shutdown` or `Deferred`: the job is `pending` again and `attempts` goes down by one, so the next claim gets the same attempt number and a new claim number. The runner also releases a claim that no handler ran (`release_claimed` in `runner.rs`). A refused release there is a no-op, as `Abandon` |
| `Release(s, TRUE)` | `release_on` with `DeferredPastCap`: the attempt counts, and the last one ends the job as `failed` |
| `detached`, `CompleteDetached` | a task that the handler spawned and that still has the lease after a release or a failure. The runner cancels the token of the attempt, but nothing forces the task to look at it |
| `Requeue` | `requeue_failed` in `store/requeue.rs`: a failed job is `pending` with `attempts = 0`, and `claims` stays |
| `ReleaseOwns` | `Owns` plus `cancel_requested_at IS NULL`, as for a success |
| `GiveUp` | `runner/attempt.rs` `cancel_after_lost_transition`: after a refused write the runner calls `cancel` with the same lease when a cancellation is requested |
| `Complete`, `Fail`, `Cancel` | `complete`/`finish_on`, `record_failure`, `cancel`; a failed predicate is `LeaseLost` in `runner.rs` |
| `RequestCancel` | `request_cancellation` (`cancellation_assignments!` in `store.rs`) |

Fixed design: `Owns` also requires `claims = <the slot's claim number>`, in the predicate of every write under a
lease. Every claim raises `claims` and nothing lowers it. `attempts` counts retries and bounds them. A slot also keeps a claim that outlived its timeout as its only one, so it receives the job
when the claim commits. A handler has two checks. The locking one keeps every other claim out until its transaction
commits, so a result can commit before the job completes. The other one takes no lock, so the lease renews during long
work. `Complete` checks the same condition again and writes the result in the same transaction, so an attempt that lost
its lease during the work writes nothing.

## Properties

- `WriteByLatestAttempt`: every owned write, and every result that commits before its job completes, came from the
  slot with the newest claim ("succeeded implies completed by the latest attempt", applied to all of them). The
  model keeps the slot of the newest claim in `newest`, so the property does not depend on the number that the
  predicate compares. Work that outlives its attempt is never the newest claim.
- `OneTerminalWritePerLease`: at most one terminal write per lease number. Results have no such bound: a job whose
  result committed can run again and commit another one.
- `ClaimsOnlyGrow`: no step lowers `claims`.
- `AttemptsBounded`: `attempts <= max_attempts`.
- `EveryAttemptReceived`: every attempt the row still counts reached a slot that can run it. `received` counts the
  claims a slot got the result of, and a release that lowers `attempts` lowers it too.
- `CancelNeverLost`: only the end of the job clears a cancellation request, and no attempt starts after it. Before
  0.51.4 a retryable failure put the job back to `pending` without the request, and the job ran again.
- `LockedRowUnchanged`: no other statement writes the row while a transaction holds its lock.
- `ExpiredJobEnds` (liveness): an expired job on its last attempt or with a cancellation request ends, also when a
  claim passed its row. It needs weak fairness on the sweep, that is, workers that keep claiming.
- `PendingEventuallyClaimed` (liveness): `status = pending ~> status # pending`, under weak fairness on
  "some idle slot claims" and on each slot finishing its attempt. Expiry and cancellation are not fair.
- `RunEnds` (liveness): `held > 0 ~> held = 0` for each slot, also when the work outlasts one lease. It needs weak
  fairness on each slot's renewal and on the commit of a result, and strong fairness on
  finishing an attempt that is not in the middle of its work.

## Configs

| Config | Expect |
|---|---|
| `JobLease.cfg` | pass (fixed predicate) |
| `JobLease_current.cfg` | violation of `WriteByLatestAttempt` |
| `JobLease_attempt_fence_current.cfg` | violation of `WriteByLatestAttempt` |
| `JobLease_requeue_resets_current.cfg` | violation of `OneTerminalWritePerLease` |
| `JobLease_lost_claim_current.cfg` | violation of `EveryAttemptReceived` |
| `JobLease_check_locks_current.cfg` | violation of `RunEnds` |

`MaxAttempts = 2` and `MaxClaims = 4`. `MaxClaims` bounds how often a release or a requeue gives attempts back. Four
claims are enough for a release and a requeue in one run. `JobLease.cfg` has 159,072 distinct states.

`writes` holds every terminal write, and every other write only when it did not come from the newest claim. The rest
can't break a property, and a job can be released any number of times, so keeping them would only add states.

The model does not count deferrals. The runner compares `deferrals` with its limit, and the model allows a release with
and without `consume` at any time. The runner drops the handler before it gives the job back, so the slot itself does
nothing more. A task that the handler spawned can go on, which is `detached`. The model keeps one such task at a time.

## Counterexample on today's code

Slot s1 (worker w1) claims the job as attempt 1. Its lease expires while the handler stalls. Slot s2, same
worker id, reclaims it as attempt 2. s1 wakes up and calls `complete`: `locked_by = w1` and the lease is
live (s2's lease), so the write succeeds and the job is marked succeeded while attempt 2 still runs.

Two tests take these steps on PostgreSQL and expect the refusal: the first case of `postgres_state_machine.rs`
(`COMPLETION_BY_AN_EARLIER_ATTEMPT`) and `stale_attempt_of_the_same_worker_loses_the_lease` in `postgres_lease.rs`.

## Counterexamples for the number in the predicate

`Design = "attempt_fence"` compares `attempts` instead of `claims`. Slot s1 claims the job as attempt 1, and its
handler spawns a task and defers. The release lowers `attempts` to 0. Slot s2 with the same worker id claims the job,
again as attempt 1. The task of s1 completes the job with its old lease while s2 runs.

`Design = "requeue_resets"` compares `claims`, but `Requeue` sets it to 0. The first claim after the requeue has the
number of the first claim before it, so two claims end the job under one lease number.

`postgres_lease_after_claim.rs` takes both ways on PostgreSQL and expects that every write of the old lease is refused.

## Counterexample for a dropped claim

`Design = "lost_claim"` has the fixed predicate, but a slot drops a claim when its call timeout passes. The
claim commits afterwards: the row is running with `attempts = 1`, and no slot holds the attempt. Only the lease
expiry frees the job, and on its last attempt the sweep fails it without a run.

The runner gives back a late claim whose lease ends before the first renewal (`release_claimed`), which is
`Release(s, FALSE)` right after `LateClaim(s)`.

`EveryAttemptReceived` assumes that the answer to a claim's `COMMIT` arrives. The store waits 35 s for it
(`answered_on` in `store/answers.rs`). When the connection is lost, or the `COMMIT` takes longer, the claim can commit
although the store returned an error. The slot then behaves as in `lost_claim` for that one claim: the lease expires,
and the attempt counts without a run. No other write of the store needs that assumption. Such a write commits in one
transaction with its check of the lease, so it counts as done before the slot drops the attempt (`Abandon`).

## Counterexample for long work under the row lock

`Design = "check_locks"` has the fixed predicate, but long work begins with the check that locks the row. Slot s1
claims the job, checks its lease and begins work that takes longer than the lease. `Extend` waits for the lock, the
work ends only after a renewal, and no step of the slot has to happen any more. The run is stuck.

In the store the runner drops the handler when the lease ends without a renewal, which the model has as `Abandon` and
does not force. The transaction rolls back and the next attempt starts the work from the beginning.

Two mutants show what each check needs. If `CheckWithoutLock` always locks, `RunEnds` fails. If `Check` doesn't
lock, the lease can expire before `CommitResult`, another slot claims the job, and the result of the older attempt
violates `WriteByLatestAttempt`. A third mutant completes without the condition, which violates the same invariant.

## Trace validation

`JobLeaseTrace.tla` checks a trace of one job against the model; `JobLeaseTrace.cfg` uses the fixed
design with `MaxAttempts = 3`, as the paired tests, and a `MaxClaims` no trace reaches. Worker ids in a trace must be the model's: `w1` (slots s1 and s2) and
`w2` (slot s3). The spec picks the slot that belongs to the logged worker and runs the logged claim.

### Several jobs in one trace

The store's traces mix many jobs, and every event carries the row's id as `args.job`.
`JobLeaseTrace.project` names that key, so `trace-check.sh` splits a trace by it and checks each job's
lines as a run of the model on their own. A failing part is reported at its line number in the whole
trace. Lines without `args.job`, like the hand-written goldens, form one part.

The split is sound because the model is one row and nothing in the store couples two rows:

- Every statement that emits an event changes a row based only on that row's columns and the clock.
  The claim picks which pending row to take, but that choice is not modelled: the taken row changes
  exactly as `Claim` says. Each sweep row is one `Sweep`, each cancelled row one `RequestCancel`.
- The clock is shared and only moves forward. In each job's part, the silent `Expire` covers the moment
  that row's lease ran out.
- Worker slots are where jobs meet, and a slot holds at most one lease at a time across all jobs. A slot
  claims only when it is idle and keeps the lease until it logs `Complete`, `Fail`, `Release`, `Cancel` or a refused
  `Extend` for it, a refused write and the `Cancel` that may follow it included, or for good if it stalls. So while a slot
  holds a lease on job A, it logs nothing for any other job. In A's part it is the model slot that holds
  that claim, and in every other part it looks idle. Per part, the leases held at once never outnumber
  the real slots per worker id (two for `w1`, one for `w2`), which is all `Claim(s)`'s `held[s] = 0` needs.

The split gives up one check. Across parts, nothing proves that the same slot did not hold leases on two
jobs at once. The test cannot do that, because `Option<JobLease>` per slot rules it out.

### Several processes

Each process writes its own file. Every event's `seq` is `nextval('baukit_trace_seq')` from the same
statement that writes the row, taken while that statement holds the row lock, so two events on one job
get `seq` values in the order their writes committed. A refused write (`owned: false`) returns no row and
holds no lock; it takes its `seq` from a second `nextval` after the statement, which is above every write
it could have seen. `enqueue_in_transaction` takes its `seq` before the caller commits, but no claim sees
the row before the commit, so the claim's `seq` is still higher.

A line for a write that changed a row goes into `baukit_trace_events (seq, process, line)` in the same
transaction as the write, so it commits or rolls back with the row: a process killed after the commit
still leaves the line, and a rolled back `enqueue_in_transaction` leaves none. A trace build creates the
table on first use; no migration adds it, and a release build never writes it. Only refused writes go to
the process's file. The compose `trace-export` service writes the table to `database.ndjson` in the
trace directory, and the collector merges it with the files. Enqueue sends the process's Lamport clock
in the job's `tracestate` (`baukit=lc:<n>`) and claim moves the worker's clock past it.
`baukit models trace --collect` merges the files by `seq`, then `clock`, and splits by `job`. The
paired test `postgres_trace_two_workers` runs two workers on separate stores and sinks and checks the
merge, and a reordered copy that must be rejected.

Worker ids in a trace must be `w1` or `w2`, the slots the model has. The template's compose `trace`
profile sets them with `[worker] worker_id`.

### Events

The store writes each event inside the transaction of the statement it describes, from the row that statement returned
(`RETURNING`), never from a second read that could see a later state. `owned` is the store's answer to
the owned-lease predicate: a returned row is `true`, none is `false`. `node` is the worker id, or `api`
for enqueue and cancellation requests.

`TraceSchema` in `JobLeaseTrace.tla` enforces these key sets: every `args` and `state` key listed is
required, except that a refused write (`owned` is `false`) may leave its `state` keys out. A missing or any
other key makes the line `invalid`, and an owned write without its `state` is rejected (see ../README.md). `job` is the
row id; the split removes it before the schema check. `locked_by` is
`none` when the column is NULL, the model's `None`.

| Event | Model action | Emitted in (`rust/crates/baukit-jobs/src/`) | `args` | `state` |
|---|---|---|---|---|
| `Enqueue` | trace spec `IsEnqueue`: the row's insert, only as a part's first line | `store.rs` `enqueue`, or `enqueue_in_transaction` in the caller's transaction, when the row was created | `job` | `attempt` (0), `status` (`pending`) |
| `Claim` | `Claim(s)` or `LateClaim(s)` | `store.rs` `claim_with_key_limit`, in its transaction, from the `TAKE_SQL` row `store/claim.rs` `claim_on` returned | `attempt`, `claim`, `job`, `worker` | `attempt`, `lease_live` (`locked_until > now`), `locked_by`, `status` |
| `Sweep` | `Sweep` | `store.rs` `claim_with_key_limit`, in its transaction and before `Claim`, once per row `RECLAIM_CANCELLED_SQL` or `FAIL_EXPIRED_FINAL_SQL` returned | `job` | `attempt`, `locked_by`, `status` (`cancelled` or `failed`) |
| `Complete` | `Complete(s)` or `CompleteDetached` | `store.rs` `complete` and `complete_lease_in_transaction`, from the row `store/lease.rs` `finish_on` returned | `claim`, `job`, `owned`, `worker` | `attempt`, `locked_by`, `status` (`succeeded`) when owned, else empty |
| `Fail` | `Fail(s, retry)` | `store.rs` `record_failure`, from its `RETURNING` row | `claim`, `job`, `owned`, `retry`, `worker` | `attempt`, `locked_by`, `status` (`pending` or `failed`) when owned, else empty |
| `Release` | `Release(s, consumed)` | `store.rs` `release`, from the row `store/lease.rs` `release_on` returned | `claim`, `consumed`, `job`, `owned`, `worker` | `attempt` (one lower unless `consumed`), `locked_by`, `status` (`pending` or `failed`) when owned, else empty |
| `Cancel` | `Cancel(s)` | `store.rs` `cancel`, from the row `finish_on` returned | `claim`, `job`, `owned`, `worker` | `attempt`, `locked_by`, `status` (`cancelled`) when owned, else empty |
| `Extend` | `Extend(s)` | `store.rs` `heartbeat`, from the row `store/lease.rs` `heartbeat_on` returned | `claim`, `job`, `owned`, `worker` | `attempt`, `locked_by`, `status` (`running`) when owned, else empty |
| `RequestCancel` | `RequestCancel` | `store.rs` `request_cancellation`, once per row its update returned | `job` | `attempt`, `cancel_requested`, `locked_by`, `status` (`cancelled` for a pending row, `running` otherwise) |
| `Requeue` | `Requeue` | `store/requeue.rs` `requeue_failed_at`, once per row its update returned | `job` | `attempt` (0), `status` (`pending`) |
| none | `Check(s)`, `CheckWithoutLock(s)` | no event: both checks only read the row | | |
| none | `CommitResult(s)` | no event: the product commits its own rows, and the job's row does not change | | |
| none | `Expire` | no emission point: time passes `locked_until` | | |
| none | `Abandon(s)` | no emission point: `runner/attempt.rs` `process_in_span` drops the attempt when the store call that records its outcome fails (`Unsettled::Store`); the row keeps its lease until it expires | | |
| none | `StopWaiting(s)`, `LateClaimEmpty(s)` | no emission point: the claim has not committed yet, or it took no row | | |

`Check(s)`, `CheckWithoutLock(s)`, `CommitResult(s)`, `Expire`, `Abandon(s)`, `StopWaiting(s)` and `LateClaimEmpty(s)` are the
silent actions: before every line the trace spec may take any of them or none.
`state` logs only what the model tracks. `locked_until` appears as `lease_live` on `Claim`, the one event
where the model sets `leaseLive`; the terminal writes clear the column, while the model leaves `leaseLive`
alone once the row is terminal. `Sweep` leaves out `cancel_requested`: the sweep clears the column, but the
model keeps `cancelReq` so a holder that saw the request can still log its refused `Cancel`.

Not emitted:

- `complete_lease_despite_cancellation_in_transaction`, which completes an owned lease although a cancellation is
  requested. Only the identity deletion of `baukit-erasure` uses it. The triggers of that crate also end its jobs as
  `failed` where this model says `cancelled`; `ErasureSaga` models both.
- the two `request_cancellation_by_key*_in_transaction` methods. A test that writes traces must use
  `request_cancellation`.
- `cleanup_terminal_jobs` and the deduplicating enqueues. The model has no matching action, so a paired test must not call them.

In a build without `trace-validation` the store adds a span event only for a refused renewal, so a job that runs for hours
does not fill its span with renewals.

A silent expiry can explain any `owned: false`, so the spec rejects a refused write only when a later
line needs the lease still live. An `owned: true` line gets no such slack, which is the F-05 case.

`finish_on` for `Complete` adds `cancel_requested_at IS NULL` to the owned-lease predicate. The model
has the same condition as `CompleteOwns`: once a cancellation is requested, the holder's `Complete` is
refused, and a trace that logs it as owned is rejected (`complete_after_cancel_request_rejected_at_3`).
A repeated cancellation request on a running row only moves `cancel_requested_at`, so `RequestCancel` on
a row that already has one is a stutter step.

`record_failure` has the same condition for a retryable failure, `FailOwns` in the model: the holder's `Fail` is
refused, also on the last attempt, and the runner's `Cancel` follows. A trace that logs the retry as owned is rejected
(`retry_after_cancel_request_rejected_at_3`). A permanent failure is recorded despite the request.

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
| `traces/missing_status_invalid_at_1.ndjson` | invalid at 1 | a Claim without the required `status` state key |
| `traces/owned_cancel_without_state_rejected_at_3.ndjson` | rejected at 3 | `cancel_running` whose owned Cancel says nothing about the row it stored |
| `traces/missing_owned_invalid_at_3.ndjson` | invalid at 3 | a Cancel without the required `owned` arg |
| `traces/complete_after_cancel_request_rejected_at_3.ndjson` | rejected at 3 | the holder's `Complete` is logged as owned after a cancellation request |
| `traces/retry_after_cancel_request_refused.ndjson` | accepted | a retryable failure after a cancellation request is refused, then the holder cancels |
| `traces/retry_after_cancel_request_rejected_at_3.ndjson` | rejected at 3 | the same failure logged as owned: the job is `pending` again and its request is gone |
| `traces/extend_then_takeover.ndjson` | accepted | a renewal, a reclaim as attempt 2 by the same worker id, the refused renewal of attempt 1, then attempt 2 renews and completes |
| `traces/stale_attempt_extends_rejected_at_3.ndjson` | rejected at 3 | attempt 1 renews as owned after the same worker id reclaimed the job as attempt 2 |
| `traces/p10_seed2_stale_complete_rejected_at_50.ndjson` | rejected at 50 | F-05 from the real store, 15 jobs interleaved: P-10 seed 2 with the number removed from the lease predicates. Attempt 1 of `w1` completes as owned after `w1` reclaimed the job as attempt 3 |
| `traces/deferral_gives_the_attempt_back.ndjson` | accepted | a deferral, a claim by the same worker id with the same attempt number, a refused release of a stale attempt, and a deferral past the limit that ends the job |
| `traces/claim_after_release_counts_the_attempt_rejected_at_3.ndjson` | rejected at 3 | the claim after a deferral logs attempt 2 |
| `traces/release_keeps_the_attempt_rejected_at_2.ndjson` | rejected at 2 | a deferral that does not consume its attempt leaves `attempts` at 1 |
| `traces/stale_attempt_releases_rejected_at_3.ndjson` | rejected at 3 | attempt 1 releases as owned after the same worker id reclaimed the job as attempt 2 |
| `traces/release_after_cancel_request_rejected_at_3.ndjson` | rejected at 3 | a release is logged as owned after a cancellation request |
| `traces/claim_after_release_reuses_the_claim_rejected_at_3.ndjson` | rejected at 3 | the claim after a deferral logs the claim number of the released one |
| `traces/work_after_a_deferral_is_refused.ndjson` | accepted | work that outlived a deferred attempt completes with its old lease and is refused |
| `traces/work_after_a_deferral_completes_rejected_at_4.ndjson` | rejected at 4 | the same completion logged as owned |
| `traces/requeue_starts_over.ndjson` | accepted | a requeue of a failed job, then a claim as attempt 1 with a new claim number |
| `traces/requeue_resets_the_claims_rejected_at_4.ndjson` | rejected at 4 | the claim after a requeue logs claim number 1 again |
| `traces/requeue_of_a_running_job_rejected_at_2.ndjson` | rejected at 2 | a requeue of a job that is running |

With `Design = "current"` the F-05 trace is accepted, which shows the rejection comes from the claim
number in the owned-lease predicate.

## Paired tests

P-10 (`rust/crates/baukit-jobs/tests/postgres_state_machine.rs`, jobs state machine on PostgreSQL) uses
the model's slots: two with worker id `w1`, one with `w2`, and `max_attempts = 3`. Four jobs are in the
queue at once, and a terminal job is replaced by a new one, up to 16 per seed. Claims choose among
several pending jobs, slots hold leases on different jobs at the same time, stalled slots keep stale
leases, a slot gives its job back for each of the three reasons, and a cancellation hits a random job, held or not. With the `trace-validation` feature and
`BAUKIT_TRACE_DIR` set, each of its eight seeds writes `JobLease/postgres_state_machine-<seed>.ndjson`,
and `make model-traces` checks every job in all eight.

The F-05 golden comes from that test. With `claims = $5` in `owned_lease_predicate` and `claims = $7`
in `record_failure` replaced by a predicate that is always true, seed 2 fails P-10's own stale-completion
assertion, and trace validation rejects the same trace at line 50.

K-17 (`lease_predicate_holds`) mirrors the SQL predicate.
