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
| `Claim`, `WorkerDelete`, `LeaseExpiry` | `worker.rs` `IdentityDeletionHandler` on baukit-jobs. A retryable answer with attempts left requeues the job; a permanent one or the last attempt fails the job and the operation (`fail_operation`, and the 0001 trigger) |
| `Accepts` | `api.rs:63` and `keycloak.rs:139`: today any 404 is success |
| `RequestCheck`, `RequestWrite` | `reject_fenced_subject` then a separate insert (lock-free) |
| `RequestGuarded` | `guard_subject` and the insert in one transaction under the subject lock |
| `Login`, `Tick` | a new IdP login (`auth_time`), DB time passing |

Fixed design: `Accept404 = "missingBody"` (404 counts only with the provider's "user not found" body, K-23)
and `Requests = "guarded"` (product writes run `guard_subject` in their own transaction). Not modelled:
`OperatorFence` (`fence_as_operator_in_transaction`), which adds a fence without product erasure.

## Properties

- `CompletedMeansErased`: a completed operation implies the IdP account is gone and no product row from a
  session at or before `erased_at` survives. Rows from a login after the fence belong to a new profile.
- `NoStaleAdmission`: no product write commits for a session the fence rejects.
- `OperationEnds` (liveness): `op = pending ~> op \in {completed, failed}`, under weak fairness on claim,
  worker deletion and the inline attempt. Lease expiry and crashes are unfair; the bounded attempt count
  makes a persistent failure end in `failed`.

## Configs

| Config | Expect |
|---|---|
| `ErasureSaga.cfg` | pass |
| `ErasureSaga_current.cfg` | violation of `CompletedMeansErased` (F-40) |
| `ErasureSaga_lockFree_current.cfg` | violation of `NoStaleAdmission` (F-42) |

`MaxTime = 2`, `MaxAttempts = 2`.

## Counterexamples on today's code

F-40: the erase locks, deletes the product rows and commits a pending operation and the fence. The inline
attempt calls the IdP, which answers 404 because the base URL is wrong. The deleter treats it as success,
the operation goes `completed`, and the IdP account still exists.

F-42: the erase takes the subject lock and deletes the product rows. A product request passes
`reject_fenced_subject`, which reads the fence without the lock. The erase commits the fence. The request
then inserts its row, which survives the erasure, and the session it came from is one the fence rejects.

## Trace validation

`ErasureSagaTrace.tla` checks a trace against the fixed design (`ErasureSagaTrace.cfg`, `MaxAttempts = 2`).
Nothing is silent. `MaxTime` is 1000 so the trace, not the model bound, decides how long the clock runs.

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
| `RequestGuarded` | `RequestGuarded` | `Saga::answer_request` after the write committed | | `rows` |
| `RequestRejected` | stutter, `Fenced(authAt)` | `Saga::answer_request` after `ProfileErased` | | |

`job` is `done` once the job row is gone, which is how both completion paths leave it.

Not driven, so not in any trace:

- `LeaseExpiry`. The runner renews its lease while the handler waits, so only a killed worker process lets
  it expire.
- `Claim` before `Inline`. The enqueue reserves the job for the inline timeout plus 5 s, so the worker
  claims it only after the inline attempt failed and released it.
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

## Paired tests

P-14 (erasure service state machine on Postgres, concurrent product writes through the template helper),
K-22 (`fence_rejects`, `replay_outcome`), K-23 (`deletion_status_outcome`), fuzz Z-12.
