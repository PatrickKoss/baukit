# M-06 ErasureSaga

One subject's erasure with identity deletion: the erase transaction and its inline attempt, the job worker,
a product request that writes for the subject, logins, crashes, and an IdP that may answer 404 for an
account it still has. Settles F-40 and F-42.

## What maps to what

| Model | Code (`rust/crates/baukit-erasure/src`) |
|---|---|
| `EraseLock` | `erase`: key lock, replay check, `guard_subject` (subject advisory lock, `REJECTED_SESSION_SQL`) |
| `EraseProduct` | `product.erase`: the DELETE sees rows committed at that point |
| `EraseCommit` | operation row, fence (`erased_at = now()`), job enqueue, commit |
| `EraseCrash` | any error or crash before commit (rollback) |
| `Inline` | `inline`: only an unclaimed job; success completes the operation and deletes the job |
| `Claim`, `WorkerDelete`, `LeaseExpiry` | `worker.rs` `IdentityDeletionHandler` on baukit-jobs. A retryable answer (a `5xx`, a `429`, or a `401` that refuses the deletion credential) with attempts left requeues the job; a permanent one or the last attempt fails the job, and the `erasure_job_failed` trigger fails the operation in the same transaction. A worker that dies before it is a `LeaseExpiry` |
| `OperatorRequeue` | `PostgresJobStore::requeue_failed` puts the failed job back to pending with zero attempts, and the `erasure_job_failed` trigger (migration 0004) returns the operation to pending in the same transaction |
| `Accepts` | `egress.rs` `deletion_outcome`, which `api.rs` and `keycloak.rs` call, and `kernel.rs` `deletion_status_outcome`: a 404 counts only with the provider's "user not found" body |
| `RequestCheck`, `RequestWrite` | `reject_fenced_subject` then a separate insert (lock-free) |
| `RequestGuarded` | `guard_subject` and the insert in one transaction under the subject lock |
| `Login`, `Tick` | a new IdP login (`auth_time`), DB time passing |

Fixed design, which is the code: `Accept404 = "missingBody"` (404 counts only with the provider's "user not found" body, K-23)
and `Requests = "guarded"` (product writes run `guard_subject` in their own transaction). Not modelled: the
hash keys of fences and operations, whose rotation `tests/key_rotation.rs` covers,
`OperatorFence` (`fence_as_operator_in_transaction`), which adds a fence without product erasure, and the
fences of `ProductErasure::further_subjects`, which have no operation of their own.

## Properties

- `CompletedMeansErased`: a completed operation implies the IdP account is gone and no product row from a
  session at or before `erased_at` survives. Rows from a login after the fence belong to a new profile.
- `NoStaleAdmission`: no product write commits for a session the fence rejects.
- `FailedMeansNoRetry`: the operation is `failed` exactly while its job is `failed`. Without the 0004 trigger a
  requeued job runs while its operation stays `failed`, and nothing can complete the erasure.
- `OperationEnds` (liveness): `op = pending ~> op \in {completed, failed}`, under weak fairness on claim,
  worker deletion and the inline attempt. Lease expiry, crashes and operator requeues are unfair; the bounded attempt count
  makes a persistent failure end in `failed`, and a requeue starts the count again.

## Configs

| Config | Expect |
|---|---|
| `ErasureSaga.cfg` | pass |
| `ErasureSaga_current.cfg` | violation of `CompletedMeansErased` (F-40) |
| `ErasureSaga_lockFree_current.cfg` | violation of `NoStaleAdmission` (F-42) |

`MaxTime = 2`, `MaxAttempts = 2`.

## Counterexamples on the earlier code

F-40: the erase locks, deletes the product rows and commits a pending operation and the fence. The inline
attempt calls the IdP, which answers 404 because the base URL is wrong. The deleter treats it as success,
the operation goes `completed`, and the IdP account still exists.

F-42: the erase takes the subject lock and deletes the product rows. A product request passes
`reject_fenced_subject`, which reads the fence without the lock. The erase commits the fence. The request
then inserts its row, which survives the erasure, and the session it came from is one the fence rejects.

## Trace validation

`ErasureSagaTrace.tla` checks a trace against the fixed design (`ErasureSagaTrace.cfg`, `MaxAttempts = 2`).
`Tick` may be silent, because production code cannot see the model's clock. `MaxTime` is 1000 so the trace,
not the model bound, decides how long the clock runs. The model only compares timestamps, so a silent
tick is allowed only while some stamp (`authAt`, `erasedAt` or a row tag) equals `now`. A second silent
tick in a row would order every stamp the same way, and without the limit a rejected production trace
searched every clock value up to 1000 and ran past the 120-second budget. Every line carries the subject in `args.subject`, and
`ErasureSagaTrace.project` makes `trace-check.sh` check each subject's lines as a trace of their own.

There are two drivers. `tests/saga_trace.rs` emits the lines from the test and logs everything it can see,
including the clock, the rows and the IdP account. `tests/saga_production_trace.rs` checks what production
code emits on its own (below).

The driver is `rust/crates/baukit-erasure/tests/saga_trace.rs`, on Postgres with one subject per seed. It
holds every process at a gate and picks the next step at random among the ones the model enables:

- the erase request is the real `ErasureService::erase` in delete mode. Its `ProductErasure` stops after
  `guard_subject` took the subject lock and again after its DELETE, so the driver can let it go on or make
  it fail (a rollback);
- the inline attempt and the worker each call their own fake IdP. Each call waits for the driver's answer,
  which `kernel::deletion_status_outcome` classifies like a provider response (204, 404 with the "user not
  found" body, a bare 404, 503);
- the worker is a real `WorkerRunner` with `IdentityDeletionHandler`. A claim shows up as its IdP call;
- a product write runs `begin_guarded_write`, then an insert tagged with the session's login tick. A write
  started while the erase holds the subject lock blocks on Postgres and is answered right after the commit
  (rejected) or the rollback (written).

The test also checks the model's invariants on the database itself: no admitted write for a fenced session,
and at the end the operation is `completed` or `failed`, with a completed one leaving no row from a session
at or before the fence and no IdP account. `model-traces` runs it with 12 seeds.

| Event | Model action | Emitted in `tests/saga_trace.rs` | `args` | `state` |
|---|---|---|---|---|
| `Tick` | `Tick` | `Saga::login`, before every login | | `now` |
| `Login` | `Login` | `Saga::login` | | `authAt` |
| `EraseLock` | `EraseLock` | `Saga::erase_lock` once the product erasure is called (lock held) | | |
| `EraseProduct` | `EraseProduct` | `Saga::erase_product` after the DELETE | | `deleted` (row tags) |
| `EraseCommit` | `EraseCommit` | `Saga::erase_commit` when the inline attempt calls the IdP | | `op`, `job`, `rows` |
| `EraseCrash` | `EraseCrash` | `Saga::erase_crash` after `erase` returned the rollback | | `rows` |
| `Inline` | `Inline(answer)` | `Saga::inline` after `erase` returned | `answer` | `op`, `job`, `account` |
| `Claim` | `Claim` | `Saga::log_claim` when the worker calls the IdP | | `attempts` |
| `WorkerDelete` | `WorkerDelete(answer)` | `Saga::worker_step` once the runner recorded the result | `answer` | `op`, `job`, `account` |
| `OperatorRequeue` | `OperatorRequeue` | `Saga::requeue` after `PostgresJobStore::requeue_failed`, only for a failed job | | `op`, `job` |
| `RequestGuarded` | `RequestGuarded` | `Saga::answer_request` after the write committed | | `rows` |
| `RequestRejected` | stutter, `Fenced(authAt)` | `Saga::answer_request` after `ProfileErased` | | |

Every line also carries `subject` in `args`. `job` is `done` once the job row is gone, which is how both completion paths leave it.

Not driven on Postgres, so not in its traces:

- `LeaseExpiry`. The runner renews its lease while the handler waits, so only a killed worker process lets
  it expire. The simulation below drives it.
- `Claim` before `Inline`. The enqueue reserves the job for the inline timeout plus 5 s, so the worker
  claims it only after the inline attempt failed and released it. That claim can land before
  `Saga::inline` reads the job. A `running` job with one more attempt than before the answer is the claim's
  doing, so the `Inline` line logs `pending` and the `Claim` line follows it.
- A login while the erase transaction is open. The model takes the fence time at the commit; the code writes
  `erased_at = now()`, which is the transaction start. A login between the two passes the fence in the code
  and not in the model. That is no hole: the session is still fenced while the operation is pending, and once
  it completes such a session is no different from one that logged in just after the commit, which the
  model allows to write into a new profile.

Goldens in `traces/`: `crash_retry_then_complete.ndjson` is seed 3. The first erase rolls back, the second
commits while a parked write waits on the lock and is rejected, the inline attempt and the first worker attempt
get a 503, and the second worker attempt deletes the account. `skipped_fence_rejected_at_7.ndjson` comes from
seed 1 with the fence INSERT in `ErasureService::erase` removed: a write that waited on the erase's lock is
admitted after the commit, which line 7 rejects (the test's own assertion fails on the same write).
`requeue_then_complete.ndjson` is written by hand: the provider is down for every attempt, the operator requeues
the job, the next attempt deletes the account and a login after the fence writes. In
`requeue_keeps_failed_rejected_at_12.ndjson` the requeue leaves the operation `failed`, as without the 0004 trigger.

## Simulation

`rust/crates/baukit-sim/tests/erasure_saga.rs` runs `MemoryErasureService` and `IdentityDeletionHandler`
on `MemoryJobStore` with two erase requests, three workers and an operator. It logs the same events as
`tests/saga_trace.rs`, plus `LeaseExpiry` (args none, state `op`, `job`) when a claim finds the lease run
out: the claim's sweep fails an exhausted job, otherwise the claim takes it again and logs its own
`Claim` next. `model-traces` checks its first eight seeds.

`traces/sim_seed22.ndjson` is seed 22: an erase that crashes before its commit, a second erase that
commits, a worker attempt that fails, another that loses its lease, the operator's requeue, a worker that
deletes the account, and a login that can write again. `sim_seed22_completed_on_retryable_rejected_at_23.ndjson`
is the same trace with that worker's answer turned into a 503 while the operation still completes.
`traces/sim_seed47.ndjson` is seed 47: a worker claims the job before the timed-out inline attempt reports.

The simulation also runs seeds that write no traces, because the model has no step for what they do:

- A second erasure. `EraseLock` requires `op = "none"`, so the model has one erasure per run.
- More than one rolled-back erase per run. `EraseCrash` sets `crashed` for good.
- A `WorkerDelete` that stops halfway: the provider answered and the worker died before
  it recorded the answer, whether the account was deleted or the request rejected.
- An answer to a worker that lost its lease, and a deferred attempt.

## Production emission

With the `trace-validation` feature, `PostgresErasureStore::with_trace` makes baukit-erasure write these
lines into `baukit_trace_events`, and baukit-auth's `SessionTrace::with_subject_logins` adds `Login`. The
`seq` comes from `baukit_trace_seq`, so lines from the api, the worker and auth processes merge into one
order. A line that describes a database change is inserted in that change's transaction.

| Event | Where | `state` |
|---|---|---|
| `Login` | baukit-auth `exchange`, after the session commits | |
| `EraseLock` | `erase`, after `guard_subject`, in the erase transaction | |
| `EraseProduct` | `erase`, after `product.erase`, in the erase transaction | |
| `EraseCommit` | `erase`, just before the commit (delete mode only) | `op`, `job` |
| `Inline(answer)` | `complete_reserved` in its transaction, or `release_reservation` before the release | `op`, `job`, none when a worker had claimed the job |
| `Claim`, `WorkerDelete(answer)` | `IdentityDeletionHandler`, once the provider answered: in the completion transaction, or on its own just before the job runner requeues or fails the job | `attempts`; `op`, `job` |
| `RequestGuarded` | `guard_subject`, in the request's transaction | |
| `RequestRejected` | `guard_subject` on `ProfileErased` | |

The answer is what the provider said, as `observe_deletion_status` saw it: a bare 404 is `404other` even
when a deleter accepts it. An inline timeout or an unreachable provider logs `retryable`.

Not emitted, by design:

- `EraseCrash`. A rolled-back erase takes its lines with it, so the trace shows an erase that never started.
- `OperatorRequeue`. baukit-jobs requeues the job and the trigger reopens the operation, and neither writes this
  trace. A production trace that holds a requeue is rejected at the next `Claim`.
- `Tick`, and the `authAt`, `rows`, `deleted` and `account` state, which the code cannot see.
- A deferred worker attempt (`Unavailable`), which consumes no attempt and is no model step. Its `Claim` is
  dropped with it.

Known gaps: a worker that dies after it logged `WorkerDelete` and before the job runner recorded the failure
leaves a line for a step that did not commit, and the next `Claim` may be rejected. An inline attempt that
ends right as its reservation runs out can find the job claimed. It then logs `Inline` before the worker's
`Claim`, which the spec may reject. An inline timeout after the provider already deleted the account logs
`retryable`, and the worker's later `404missing` is then not possible in the model. The last two need the
provider to answer at the timeout's edge.

`tests/saga_production_trace.rs` runs the api, worker and auth processes on one Postgres with the real
`ClerkAccountDeleter` against a mock IdP: an inline deletion with writes before and after, a provider down
for the inline attempt and the first claim, a bare 404 that fails the operation, and a write that holds the
subject lock while the erase starts. With `BAUKIT_TRACE_DIR` set it writes them to
`ErasureSaga/saga_production.ndjson`. It also runs the two bugs of `ErasureSaga_current.cfg` as copies of
the old code: F-40 as a deleter that accepts any 404, rejected at its `Inline(404other)` line, and F-42 as a
`reject_fenced_subject` check followed by an insert in a later transaction, rejected at its
`RequestGuarded` line. Those land in `saga_production_f40_rejected_at_<N>.ndjson` and
`saga_production_f42_rejected_at_<N>.ndjson`.

## Paired tests

P-14 (erasure service state machine on Postgres, concurrent product writes through the template helper),
K-22 (`fence_rejects`, `replay_outcome`), K-23 (`deletion_status_outcome`), fuzz Z-12.
