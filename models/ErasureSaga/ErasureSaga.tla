----------------------------- MODULE ErasureSaga -----------------------------
\* M-06: one subject's erasure saga.
\* Guards: rust/crates/baukit-erasure/src/keycloak.rs
\* Guards: rust/crates/baukit-erasure/src/kernel.rs
\* Guards: rust/crates/baukit-erasure/migrations/0004_erasure_operation_requeue.sql
\* Guards: rust/crates/baukit-erasure/migrations/0007_erasure_cancelled_job.sql
\* Mutant: models/ErasureSaga/ErasureSaga.tla: ` /\ Accept404 = "any"` -> ``
\* Mutant: models/ErasureSaga/ErasureSaga.tla: `op' = "pending" /\ job' = "pending"` -> `op' = op /\ job' = "pending"`
\* Mutant: models/ErasureSaga/ErasureSaga.tla: `job' = "failed" /\ op' = "failed" /\ UNCHANGED cancelReq` -> `job' = "cancelled" /\ UNCHANGED <<op, cancelReq>>`
\* Mutant: models/ErasureSaga/ErasureSaga.tla: `/\ attempts < MaxAttempts /\ ~cancelReq` -> `/\ attempts < MaxAttempts`
\* Mutant: models/ErasureSaga/ErasureSaga.tla: `IF attempts >= MaxAttempts \/ cancelReq` -> `IF attempts >= MaxAttempts`
\* Omits: rust/crates/baukit-erasure/src/postgres/operator.rs::fence_as_operator_in_transaction (adds a fence without product erasure)
\* Omits: rust/crates/baukit-erasure/src/store.rs::further_subjects (`erase` fences them but starts no operation for them, further_subjects.rs covers them)
\* Omits: rust/crates/baukit-jobs/src/store.rs::cleanup_terminal_jobs (the operation keeps its state, and a deleted job can no longer be requeued)
\* Omits: rust/crates/baukit-jobs/src/store/lease.rs::release_on (a deferral up to the cap undoes its claim, one past the cap is a retryable `WorkerDelete`)
\* Synced: adddb1949b8405d7f976f9fbe760c43fb7aa1831
(* One subject's erasure: the erase transaction, the identity-deletion job
   with an inline attempt and a worker, a product request path, logins, and an
   IdP that may answer 404 for an account it still has. See README.md for the
   mapping to baukit-erasure. *)
EXTENDS Integers

CONSTANTS
    Accept404,    \* "any" (before F-40) or "missingBody" (the code): which 404 counts as deleted
    Requests,     \* "lockFree" (before F-42, reject_fenced_subject) or "guarded" (the code)
    MaxTime,      \* logical clock bound
    MaxAttempts   \* identity-deletion job attempts

ASSUME Accept404 \in {"any", "missingBody"} /\ Requests \in {"lockFree", "guarded"}

None == "none"
\* IdP answers to a DELETE: deleted now; 404 with the provider's "user not
\* found" body; 404 from a wrong base URL or a non-provider subject; 5xx, 429,
\* a 401 that refuses baukit's own credential, or no answer in time.
Answers == {"ok", "404missing", "404other", "retryable"}

VARIABLES
    now,          \* logical clock (the store's clock, and the IdP's for auth_time)
    rows,         \* committed product rows, each tagged with its writer's auth_time
    account,      \* IdP account: "exists" or "deleted"
    op,           \* erasure_operations.state: None, "pending", "completed", "failed"
    erasedAt,     \* erasure_fences.erased_at, or -1
    job,          \* identity-deletion job: None, "pending", "running", "done", "failed"
    attempts,
    cancelReq,    \* job_outbox.cancel_requested_at is set on the running job
    authAt,       \* the user's session auth_time (latest login)
    ePc,          \* erase request: "idle", "locked", "erased", "committed", "done"
    eDeleted,     \* rows the erase transaction's DELETE saw
    lockHeld,     \* subject advisory lock holder: None, "erase", "request"
    rPc,          \* product request: "idle", "checked"
    staleAdmit,   \* a product write committed for a session the fence rejects
    crashed       \* the erase handler crashed before commit once

vars == <<now, rows, account, op, erasedAt, job, attempts, cancelReq, authAt, ePc,
          eDeleted, lockHeld, rPc, staleAdmit, crashed>>

Init ==
    /\ now = 0
    /\ rows = {0}
    /\ account = "exists"
    /\ op = None
    /\ erasedAt = -1
    /\ job = None
    /\ attempts = 0
    /\ cancelReq = FALSE
    /\ authAt = 0
    /\ ePc = "idle"
    /\ eDeleted = {}
    /\ lockHeld = None
    /\ rPc = "idle"
    /\ staleAdmit = FALSE
    /\ crashed = FALSE

\* REJECTED_SESSION_SQL: fenced if auth_time <= erased_at or an operation is
\* not completed.
Fenced(a) == erasedAt >= 0 /\ (a <= erasedAt \/ op # "completed")

\* The deleter's mapping of an IdP answer. Before F-40 any 404 was success.
\* Now only a 404 with the provider's "missing" body is.
Accepts(ans) ==
    \/ ans = "ok"
    \/ ans = "404missing"
    \/ ans = "404other" /\ Accept404 = "any"

\* Which answers the IdP can give right now.
Possible(ans) ==
    CASE ans = "ok"         -> account = "exists"
      [] ans = "404missing" -> account = "deleted"
      [] OTHER              -> TRUE

\* The IdP acts on a DELETE whatever becomes of its answer. A caller that got no
\* answer cannot tell whether the account is gone.
AccountAfter(ans) ==
    CASE ans = "ok"        -> account' = "deleted"
      [] ans = "retryable" -> account' \in {account, "deleted"}
      [] OTHER             -> UNCHANGED account

Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<rows, account, op, erasedAt, job, attempts, authAt, ePc,
                   eDeleted, lockHeld, rPc, staleAdmit, crashed, cancelReq>>

Login ==
    /\ authAt < now
    /\ authAt' = now
    /\ UNCHANGED <<now, rows, account, op, erasedAt, job, attempts, ePc,
                   eDeleted, lockHeld, rPc, staleAdmit, crashed, cancelReq>>

(* ---- Erase: one transaction, then an inline attempt ---- *)

\* lock(key) + replay check + guard_subject (takes the subject lock).
EraseLock ==
    /\ ePc = "idle" /\ op = None
    /\ lockHeld = None
    /\ ~Fenced(authAt)
    /\ lockHeld' = "erase"
    /\ ePc' = "locked"
    /\ UNCHANGED <<now, rows, account, op, erasedAt, job, attempts, authAt,
                   eDeleted, rPc, staleAdmit, crashed, cancelReq>>

\* product.erase: DELETE sees the rows committed now. Rows a concurrent
\* transaction commits later are not deleted.
EraseProduct ==
    /\ ePc = "locked"
    /\ eDeleted' = rows
    /\ ePc' = "erased"
    /\ UNCHANGED <<now, rows, account, op, erasedAt, job, attempts, authAt,
                   lockHeld, rPc, staleAdmit, crashed, cancelReq>>

\* operation row + fence + enqueue job, commit. The code reads the fence time
\* after product.erase, just before the commit.
EraseCommit ==
    /\ ePc = "erased"
    /\ rows' = rows \ eDeleted
    /\ op' = "pending"
    /\ erasedAt' = now
    /\ job' = "pending"
    /\ lockHeld' = None
    /\ ePc' = "committed"
    /\ UNCHANGED <<now, account, attempts, authAt, eDeleted, rPc, staleAdmit, crashed, cancelReq>>

\* A crash or error before commit rolls everything back. So does a unit of work
\* that require_open refuses, because a hook ended or replaced its transaction.
EraseCrash ==
    /\ ePc \in {"locked", "erased"}
    /\ ~crashed
    /\ crashed' = TRUE
    /\ ePc' = "idle"
    /\ lockHeld' = None
    /\ UNCHANGED <<now, rows, account, op, erasedAt, job, attempts, authAt,
                   eDeleted, rPc, staleAdmit, cancelReq>>

\* inline: calls the IdP first, then completes the operation and deletes the job
\* in one transaction, only while no worker claimed the job. Any failure, also
\* one of that transaction, leaves the job to the worker.
Inline(ans) ==
    /\ ePc = "committed"
    /\ Possible(ans)
    /\ ePc' = "done"
    /\ AccountAfter(ans)
    /\ \/ job = "pending" /\ Accepts(ans) /\ op' = "completed" /\ job' = "done"
       \/ UNCHANGED <<op, job>>
    /\ UNCHANGED <<now, rows, erasedAt, attempts, authAt, eDeleted, lockHeld,
                   rPc, staleAdmit, crashed, cancelReq>>

(* ---- Worker (IdentityDeletionHandler on baukit-jobs) ---- *)

Claim ==
    /\ job = "pending" /\ attempts < MaxAttempts
    /\ job' = "running"
    /\ attempts' = attempts + 1
    /\ UNCHANGED <<now, rows, account, op, erasedAt, authAt, ePc, eDeleted,
                   lockHeld, rPc, staleAdmit, crashed, cancelReq>>

\* delete_account, then complete_in_transaction + store.complete + delete job,
\* or a failure. A retryable answer or a refused completion transaction requeues
\* the job while attempts are left; a permanent one (a 404 the deleter does not accept) or the last attempt fails
\* the job, and the erasure_job_failed trigger fails the operation in the same
\* transaction. The code has one step here as well: the worker writes no failure
\* of its own, so a crash before that transaction is a LeaseExpiry with the
\* operation still pending.
WorkerDelete(ans) ==
    /\ job = "running"
    /\ Possible(ans)
    /\ AccountAfter(ans)
    /\ \/ Accepts(ans) /\ op' = "completed" /\ job' = "done"
       \/ IF (Accepts(ans) \/ ans = "retryable") /\ attempts < MaxAttempts /\ ~cancelReq
          THEN job' = "pending" /\ UNCHANGED op
          ELSE job' = "failed" /\ op' = "failed"
    /\ cancelReq' = FALSE
    /\ UNCHANGED <<now, rows, erasedAt, attempts, authAt, ePc, eDeleted,
                   lockHeld, rPc, staleAdmit, crashed>>

\* The worker dies or stalls, before or after the IdP deleted the account, and
\* its lease expires: claim's sweep fails an exhausted job, otherwise the job is
\* claimable again.
LeaseExpiry ==
    /\ job = "running"
    /\ IF attempts >= MaxAttempts \/ cancelReq
       THEN job' = "failed" /\ op' = "failed"
       ELSE job' = "pending" /\ UNCHANGED op
    /\ cancelReq' = FALSE
    /\ account' \in {account, "deleted"}
    /\ UNCHANGED <<now, rows, erasedAt, attempts, authAt, ePc,
                   eDeleted, lockHeld, rPc, staleAdmit, crashed>>

\* requeue_failed puts the failed job back to pending with zero attempts, and
\* the erasure_job_failed trigger (0004) reopens the operation in the same
\* transaction. The reset attempt count keeps the state space finite, so an
\* operator may requeue any number of times.
OperatorRequeue ==
    /\ job = "failed" /\ op = "failed"
    /\ op' = "pending" /\ job' = "pending"
    /\ attempts' = 0
    /\ UNCHANGED <<now, rows, account, erasedAt, authAt, ePc, eDeleted,
                   lockHeld, rPc, staleAdmit, crashed, cancelReq>>

\* baukit-jobs cancels a pending job at once and only marks a running one. The
\* erasure_job_cancelled trigger (0007) ends the job as failed wherever it would
\* end cancelled, so erasure_job_failed fails the operation in the same
\* transaction. The running attempt goes on, and an account it deleted completes
\* the operation. record_failure refuses to retry a job with the mark, and the
\* runner cancels it instead.
OperatorCancel ==
    /\ \/ job = "pending" /\ job' = "failed" /\ op' = "failed" /\ UNCHANGED cancelReq
       \/ job = "running" /\ cancelReq' = TRUE /\ UNCHANGED <<op, job>>
    /\ UNCHANGED <<now, rows, account, erasedAt, attempts, authAt, ePc, eDeleted,
                   lockHeld, rPc, staleAdmit, crashed>>

(* ---- Product request that writes for the subject ---- *)

Write ==
    /\ rows' = rows \cup {authAt}
    /\ staleAdmit' = (staleAdmit \/ Fenced(authAt))

\* Lock-free: reject_fenced_subject reads the fence, then a later transaction
\* inserts (get-or-create profile, push registration).
\* trace: not observed (lock-free design only; the trace checks the guarded design)
RequestCheck ==
    /\ Requests = "lockFree"
    /\ rPc = "idle"
    /\ ~Fenced(authAt)
    /\ rPc' = "checked"
    /\ UNCHANGED <<now, rows, account, op, erasedAt, job, attempts, authAt,
                   ePc, eDeleted, lockHeld, staleAdmit, crashed, cancelReq>>

\* trace: not observed (lock-free design only; the trace checks the guarded design)
RequestWrite ==
    /\ rPc = "checked"
    /\ Write
    /\ rPc' = "idle"
    /\ UNCHANGED <<now, account, op, erasedAt, job, attempts, authAt, ePc,
                   eDeleted, lockHeld, crashed, cancelReq>>

\* Guarded: guard_subject and the insert in one transaction under the
\* subject lock. Modelled as one step taken while nobody holds the lock.
RequestGuarded ==
    /\ Requests = "guarded"
    /\ rPc = "idle"
    /\ lockHeld = None
    /\ ~Fenced(authAt)
    /\ Write
    /\ UNCHANGED <<now, account, op, erasedAt, job, attempts, authAt, ePc,
                   eDeleted, lockHeld, rPc, crashed, cancelReq>>

Next ==
    \/ Tick \/ Login
    \/ EraseLock \/ EraseProduct \/ EraseCommit \/ EraseCrash
    \/ \E a \in Answers : Inline(a) \/ WorkerDelete(a)
    \/ Claim \/ LeaseExpiry \/ OperatorRequeue \/ OperatorCancel
    \/ RequestCheck \/ RequestWrite \/ RequestGuarded

\* The job runner keeps claiming and running the job. The inline attempt is not
\* fair, because its process can die right after the commit. Lease expiry,
\* crashes and what operators do are not fair either.
Fairness ==
    /\ WF_vars(Claim)
    /\ WF_vars(\E a \in Answers : WorkerDelete(a))

Spec == Init /\ [][Next]_vars
FairSpec == Spec /\ Fairness

(* Invariants *)

\* Rows written by a session that logged in after the fence belong to a new
\* profile and are allowed.
CompletedMeansErased ==
    op = "completed" =>
        /\ \A a \in rows : a > erasedAt
        /\ account = "deleted"

NoStaleAdmission == ~staleAdmit

\* A failed operation is one that no job will retry.
FailedMeansNoRetry == (op = "failed") = (job = "failed")

\* No operation waits for a job that nothing will run.
PendingHasJob == op = "pending" => job \in {"pending", "running"}

\* A cancellation request stays until the attempt ends the job for good.
CancelEndsJob == [][cancelReq /\ ~cancelReq' => job' \in {"done", "failed"}]_vars

(* Liveness: every operation ends completed or failed. *)
OperationEnds == (op = "pending") ~> (op \in {"completed", "failed"})

=============================================================================
