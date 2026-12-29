# M-06 ErasureSaga

One subject's erasure with identity deletion: the erase transaction and its inline attempt, the job worker,
a product request that writes for the subject, logins, crashes, and an IdP that may answer 404 for an
account it still has. Settles F-40 and F-42.

## What maps to what

| Model | Code (`rust/crates/baukit-erasure/src`) |
|---|---|
| `EraseLock` | `erase`: key lock, replay check, `lock_subjects`, then `guard` (subject advisory lock, `REJECTED_SESSION_SQL`) |
| `EraseProduct` | `product.erase`: the DELETE sees rows committed at that point |
| `EraseCommit` | operation row, fence (`erased_at` from the store's clock, read after `product.erase`), job enqueue, commit |
| `EraseCrash` | any error or crash before commit (rollback), also a unit of work that `require_open` refuses after `further_subjects`, `product.erase` or the audit hook |
| `Inline` | `inline`: the provider call, then `complete_reserved` completes the operation and deletes the job, only while no worker claimed it. A timeout, or a completion transaction that fails, leaves both pending although the account can be gone |
| `Claim`, `WorkerDelete`, `LeaseExpiry` | `worker.rs` `IdentityDeletionHandler` on baukit-jobs. A retryable answer (a `5xx`, a `429`, or a `401` that refuses the deletion credential) or a completion transaction that fails requeues the job while attempts are left; a permanent one or the last attempt fails the job, and the `erasure_job_failed` trigger fails the operation in the same transaction. A worker that dies before it is a `LeaseExpiry`, before or after the provider deleted the account |
| `OperatorRequeue` | `PostgresJobStore::requeue_failed` puts the failed job back to pending with zero attempts, and the `erasure_job_failed` trigger (migration 0004) returns the operation to pending in the same transaction |
| `OperatorCancel` | any `request_cancellation*` of `PostgresJobStore`. The `erasure_job_cancelled` trigger (migration 0007) ends a pending job as `failed` instead of `cancelled`, and `erasure_job_failed` fails the operation in the same transaction. A running job only gets the mark: `finishes_despite_cancellation` lets the attempt go on, and `complete_lease` records a deleted account. Any other end of the attempt fails the job |
| `Accepts` | `kernel::deletion_status_outcome`, which the deleters in `api.rs` and `keycloak.rs` reach through `deletion_outcome` in `egress.rs`: `2xx`, or a 404 whose body names a missing user |
| `AccountAfter` | what the DELETE did at the provider. The provider can delete the account and the caller gets no answer |
| `RequestCheck`, `RequestWrite` | the request path before F-42: `reject_fenced_subject` then a separate insert (lock-free) |
| `RequestGuarded` | `guard_subject` and the insert in one transaction under the subject lock: `begin_guarded_write`, and inside `with_write_fence` also `begin_fenced_write` and `try_begin_fenced_write` |
| `Login`, `Tick` | a new IdP login (`auth_time`), time passing. A token refresh is no `Login`, because it keeps `auth_time` |

The code: `Accept404 = "missingBody"` (404 counts only with the provider's "user not found" body, K-23)
and `Requests = "guarded"` (product writes run `guard_subject` in their own transaction). Not modelled:

- The hash keys of fences and operations, whose rotation `tests/key_rotation.rs` covers.
- `OperatorFence` (`fence_as_operator_in_transaction`), which adds a fence without product erasure.
- Further subjects. `erase` locks and fences them in its transaction but starts no operation and no identity
  deletion for them. `tests/further_subjects.rs` covers them.
- A hook that commits the lent transaction itself. The deletes it made stay, `require_open` refuses the unit
  of work, and the subject has no fence and no operation until the client erases again. `tests/lent_transaction.rs`
  covers the refusal.
- A write that begins inside `with_system_writes`, such as one of a job. It takes no lock and checks no fence. Any
  other write outside `with_write_fence` is refused before it runs a statement.
- An attempt that gives its claim back: one of the first `max_deferrals` deferrals, or a retryable failure while
  the worker shuts down. The job is pending again with the attempts it had before the claim. A deferral past
  `max_deferrals` keeps its attempt. It is `WorkerDelete` with a retryable answer, so the last attempt fails the
  job and the operation, and an operator can requeue them. `tests/deferred_past_cap.rs` covers it.
- Purging the failed identity job. The operation stays `failed` and there is nothing left to requeue.
- Clock skew. The model compares `auth_time` and `erased_at` on one clock. In production the first comes from the
  IdP and the second from the api process. An IdP clock that runs ahead can date a login from just before the
  erasure after it.

## Properties

- `CompletedMeansErased`: a completed operation implies the IdP account is gone and no product row from a
  session at or before `erased_at` survives. Rows from a login after the fence belong to a new profile.
- `NoStaleAdmission`: no product write commits for a session the fence rejects.
- `FailedMeansNoRetry`: the operation is `failed` exactly while its job is `failed`. Without the 0004 trigger a
  requeued job runs while its operation stays `failed`, and nothing can complete the erasure.
- `PendingHasJob`: a `pending` operation has a pending or running job. Without the 0007 trigger a cancelled job
  left its operation `pending` for good.
- `CancelEndsJob`: once a running job has a cancellation request, its attempt ends the job as done or failed. It
  never goes back to pending, because `record_failure` refuses the retry and the runner cancels the job.
- `OperationEnds` (liveness): `op = pending ~> op \in {completed, failed}`, under weak fairness on claim and
  worker deletion. The inline attempt is unfair, because its process can die right after the commit.
  Lease expiry, crashes, cancellations and operator requeues are unfair; the bounded attempt count
  makes a persistent failure end in `failed`, and a requeue starts the count again.

## Configs

| Config | Expect |
|---|---|
| `ErasureSaga.cfg` | pass |
| `ErasureSaga_current.cfg` | violation of `CompletedMeansErased` (F-40) |
| `ErasureSaga_lockFree_current.cfg` | violation of `NoStaleAdmission` (F-42) |

`MaxTime = 2`, `MaxAttempts = 2`.

## Counterexamples on the code before the fixes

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
| `OperatorCancel` | `OperatorCancel` | `Saga::cancel` after `PostgresJobStore::request_cancellation`, only for a pending or running job | | `op`, `job`, `cancelReq` |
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
- A login while a product write waits for the erase's lock. The model has one session, so the write would be
  tagged with the new login.

A login can come while the erase transaction is open. The code reads `erased_at` after `product.erase` returned,
so the fence covers that login, as in the model. Only a login between that read and the commit passes the fence in the
code and not in the model. That is no hole: the session is still fenced while the operation is pending, and once
it completes such a session is no different from one that logged in just after the commit, which the
model allows to write into a new profile.

Goldens in `traces/`: `crash_retry_then_complete.ndjson` is seed 3 of the driver before it logged in during an erase.
The first erase rolls back, the second
commits while a parked write waits on the lock and is rejected, the inline attempt and the first worker attempt
get a 503, and the second worker attempt deletes the account. `skipped_fence_rejected_at_7.ndjson` comes from
its seed 1 with the fence INSERT in `ErasureService::erase` removed: a write that waited on the erase's lock is
admitted after the commit, which line 7 rejects (the test's own assertion fails on the same write).
`requeue_then_complete.ndjson` is written by hand: the provider is down for every attempt, the operator requeues
the job, the next attempt deletes the account and a login after the fence writes. In
`requeue_keeps_failed_rejected_at_12.ndjson` the requeue leaves the operation `failed`, as without the 0004 trigger.
`cancel_then_requeue_completes.ndjson` is written by hand too: an operator cancels the job while it is pending, while an
attempt runs that then fails, and while an attempt runs that deletes the account. In
`cancel_leaves_pending_rejected_at_4.ndjson` the cancelled job leaves its operation `pending`, as without the 0007 trigger.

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

The simulation also runs seeds that write no traces, because the model has no step for what most of them do:

- A cancelled identity job. The model has that step and `tests/saga_trace.rs` checks it. The model-scope seeds leave
  it out, because one more random choice would change the golden seeds.
- A second erasure. `EraseLock` requires `op = "none"`, so the model has one erasure per run.
- More than one rolled-back erase per run. `EraseCrash` sets `crashed` for good.
- A worker that dies after the provider rejected the request and before it recorded the failure.
- An account the provider deleted without an answer. The model has that step. The model-scope seeds leave it out,
  because one more random choice would change the golden seeds, and `tests/saga_production_trace.rs` checks it.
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
| `Inline(answer)` | `complete_reserved` in its transaction, or `release_reservation` before the release, also with `ok` when the completion transaction failed | `op`, `job`, none when a worker had claimed the job |
| `Claim`, `WorkerDelete(answer)` | `IdentityDeletionHandler`, once the provider answered: in the completion transaction, or on its own just before the job runner requeues or fails the job | `attempts`; `op`, `job` |
| `RequestGuarded` | `guard_subject`, in the request's transaction | |
| `RequestRejected` | `guard_subject` on `ProfileErased` | |

The answer is what the provider said, as `observe_deletion_status` saw it: a bare 404 is `404other` even
when a deleter accepts it. An inline timeout or an unreachable provider logs `retryable`.

Not emitted, by design:

- `EraseCrash`. A rolled-back erase takes its lines with it, so the trace shows an erase that never started.
- `OperatorRequeue`. baukit-jobs requeues the job and the trigger reopens the operation, and neither writes this
  trace. A production trace that holds a requeue is rejected at the next `Claim`.
- `OperatorCancel`, for the same reason. A production trace is rejected at the next line of a job that was cancelled
  while it was pending.
- `Tick`, and the `authAt`, `rows`, `deleted` and `account` state, which the code cannot see.
- A deferred worker attempt (`Unavailable`). Its `Claim` is dropped with it. Up to `max_deferrals` it consumes no
  attempt and is no model step.

Known gaps, in which the spec may reject the trace of a correct run:

- A worker that dies after it logged `WorkerDelete` and before the job runner recorded the failure leaves a line
  for a step that did not commit. The next `Claim` may be rejected.
- A worker that is shutting down gives a retryable attempt back after the handler logged `WorkerDelete`. The next
  `Claim` then has the same attempt number.
- A worker whose completion transaction fails logs neither its `Claim` nor its `WorkerDelete`, so the next `Claim`
  skips an attempt number. A lost lease does the same, and so does a deferral past `max_deferrals`, which uses an
  attempt.
- An inline attempt that ends right as its reservation runs out can find the job claimed. It then logs `Inline`
  before the worker's `Claim`, which logs only with its answer.
- `Login` is logged after the session commits. An erase that fences the login in between has its `EraseCommit` line first.
- A request for a further subject of another account's erasure logs `RequestRejected`, and that subject has no
  `EraseCommit` line.

`tests/saga_production_trace.rs` runs the api, worker and auth processes on one Postgres with the real
`ClerkAccountDeleter` against a mock IdP: an inline deletion with writes before and after, a provider down
for the inline attempt and the first claim, a bare 404 that fails the operation, a write that holds the
subject lock while the erase starts, a provider that deletes the account after the inline timeout, and an inline
completion that the database refuses. With `BAUKIT_TRACE_DIR` set it writes them to
`ErasureSaga/saga_production.ndjson`. It also runs the two bugs of `ErasureSaga_current.cfg` as copies of
the old code: F-40 as a deleter that accepts any 404, rejected at its `Inline(404other)` line, and F-42 as a
`reject_fenced_subject` check followed by an insert in a later transaction, rejected at its
`RequestGuarded` line. Those land in `saga_production_f40_rejected_at_<N>.ndjson` and
`saga_production_f42_rejected_at_<N>.ndjson`.

## Paired tests

P-14 (erasure service state machine on Postgres, concurrent product writes through the template helper),
K-22 (`fence_rejects`), K-23 (`deletion_status_outcome`), fuzz Z-12.
