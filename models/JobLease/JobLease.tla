------------------------------ MODULE JobLease ------------------------------
\* M-02: the lease and attempt fence of one job_outbox row.
\* Guards: rust/crates/baukit-jobs/src/lease.rs
\* Mutant: models/JobLease/JobLease.tla: `/\ Design # "current" => attempts = held[s]` -> `/\ TRUE`
\* Mutant: models/JobLease/JobLease.tla: `FailOwns(s, retry) == Owns(s) /\ ~(retry /\ cancelReq)` -> `FailOwns(s, retry) == Owns(s)`
\* Mutant: models/JobLease/JobLease.tla: `IF Design = "check_locks"` -> `IF TRUE`
\* Mutant: models/JobLease/JobLease.tla: `/\ LockRow(s)` -> `/\ UNCHANGED rowLock`
\* Mutant: models/JobLease/JobLease.tla: `IF CompleteOwns(s)` -> `IF TRUE`
\* Mutant: models/JobLease/JobLease.tla: `/\ rowLock = None /\ status = "running" /\ ~leaseLive` -> `/\ status = "running" /\ ~leaseLive`
\* Mutant: models/JobLease/JobLease.tla: `\/ ~cancelReq /\ attempts >= MaxAttempts /\ status' = "failed"` -> `\/ FALSE /\ status' = "failed"`
\* Omits: rust/crates/baukit-jobs/src/store/lease.rs::release_on (a deferral or a shutdown gives the job back, under the same lease predicate as `Complete`)
\* Omits: rust/crates/baukit-jobs/src/runner.rs::release_claimed (gives back a claim that no handler ran, through `release_on`)
\* Omits: rust/crates/baukit-jobs/src/store/requeue.rs::requeue_failed_on (an operator starts a failed job again, which holds no lease)
\* Omits: rust/crates/baukit-jobs/src/store.rs::cleanup_terminal_jobs (deletes ended rows, which no slot can claim)
\* Omits: rust/crates/baukit-jobs/src/store.rs::request_cancellation_by_key_on (sets the same columns as `RequestCancel`, for the rows with one key)
\* Omits: rust/crates/baukit-jobs/src/store.rs::request_cancellation_by_key_prefix_on (sets the same columns as `RequestCancel`, for the rows with one key prefix)
\* Omits: rust/crates/baukit-jobs/src/store/enqueue.rs::enqueue_deduplicated_on (decides whether a row is created, and the model starts with the row)
\* Omits: rust/crates/baukit-jobs/src/store/lease.rs::complete_lease_despite_cancellation_in_transaction (ErasureSaga models it)
\* Synced: 7e50d834a5b26a4787c75cf638acdc8a60f4300f
(* One job_outbox row, runner slots that share a worker id, lease expiry and
   renewal, cancellation, and the row lock of a handler's open transaction. See README.md for the mapping to baukit-jobs. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    \* Runner concurrency slots; "s3" belongs to a second runner.
    \* @type: Set(Str);
    Slots,
    \* @type: Int;
    MaxAttempts,
    \* "current": lease predicate is worker id + expiry.
    \* "lost_claim": "fixed", but a slot drops a claim that outlives its
    \*            timeout and starts another one.
    \* "check_locks": "fixed", but work that outlasts the lease begins with the
    \*            check that locks the row until its transaction ends.
    \* "fixed":   the attempt number is part of every terminal write, and a slot
    \*            keeps the claim it stopped waiting for as its only one.
    \* @type: Str;
    Design

ASSUME Design \in {"current", "lost_claim", "check_locks", "fixed"} /\ MaxAttempts \in Nat \ {0}

\* Slots of one runner share its worker id.
WorkerOf == [s \in Slots |-> IF s = "s3" THEN "w2" ELSE "w1"]

None == "none"
Terminal == {"succeeded", "failed", "cancelled"}

VARIABLES
    \* pending, running, succeeded, failed, cancelled
    \* @type: Str;
    status,
    \* job_outbox.attempts
    \* @type: Int;
    attempts,
    \* worker id or None
    \* @type: Str;
    lockedBy,
    \* locked_until > now
    \* @type: Bool;
    leaseLive,
    \* cancel_requested_at IS NOT NULL
    \* @type: Bool;
    cancelReq,
    \* slot -> attempt number it is running, 0 when idle
    \* @type: Str -> Int;
    held,
    \* slot -> its claim outlived the call timeout and is still in flight
    \* @type: Str -> Bool;
    late,
    \* the slot whose open transaction holds the row lock, or None
    \* @type: Str;
    rowLock,
    \* slot -> the transaction its handler has open after a lease check:
    \* "none", "short" (the result commits before the job completes) or "long"
    \* (the work outlasts the lease, and the job completes in it)
    \* @type: Str -> Str;
    work,
    \* attempts that some slot received from its claim
    \* @type: Int;
    received,
    \* owned writes and committed results so far: set of [slot, attempt, latest, kind]
    \* @type: Set({ slot: Str, attempt: Int, latest: Int, kind: Str });
    writes

vars == <<status, attempts, lockedBy, leaseLive, cancelReq, held, late, rowLock, work, received, writes>>

TypeOK ==
    /\ status \in {"pending", "running"} \cup Terminal
    /\ attempts \in 0..MaxAttempts
    /\ held \in [Slots -> 0..MaxAttempts]
    /\ late \in [Slots -> BOOLEAN]
    /\ rowLock \in Slots \cup {None}
    /\ work \in [Slots -> {"none", "short", "long"}]
    /\ received \in 0..MaxAttempts

Init ==
    /\ status = "pending"
    /\ attempts = 0
    /\ lockedBy = None
    /\ leaseLive = FALSE
    /\ cancelReq = FALSE
    /\ held = [s \in Slots |-> 0]
    /\ late = [s \in Slots |-> FALSE]
    /\ rowLock = None
    /\ work = [s \in Slots |-> "none"]
    /\ received = 0
    /\ writes = {}

\* claim: the candidate CTE plus UPDATE ... attempts = attempts + 1.
Claimable ==
    /\ attempts < MaxAttempts
    /\ ~cancelReq
    /\ \/ status = "pending"
       \/ status = "running" /\ ~leaseLive

\* FOR UPDATE SKIP LOCKED passes over a locked row.
TakeRow(s) ==
    /\ Claimable
    /\ rowLock = None
    /\ status' = "running"
    /\ attempts' = attempts + 1
    /\ lockedBy' = WorkerOf[s]
    /\ leaseLive' = TRUE
    /\ UNCHANGED <<cancelReq, rowLock, work, writes>>

Receive(s) ==
    /\ held' = [held EXCEPT ![s] = attempts + 1]
    /\ received' = received + 1

KeepsLateClaim == Design # "lost_claim"

Claim(s) ==
    /\ held[s] = 0
    /\ KeepsLateClaim => ~late[s]
    /\ TakeRow(s)
    /\ Receive(s)
    /\ UNCHANGED late

\* store_call_timeout passes while the claim is in flight.
\* trace: not observed (the claim has not committed; the trace spec takes it silently)
StopWaiting(s) ==
    /\ held[s] = 0
    /\ ~late[s]
    /\ late' = [late EXCEPT ![s] = TRUE]
    /\ UNCHANGED <<status, attempts, lockedBy, leaseLive, cancelReq, held, rowLock, work, received, writes>>

\* The late claim commits. A slot that dropped it never learns of its lease.
LateClaim(s) ==
    /\ late[s]
    /\ TakeRow(s)
    /\ late' = [late EXCEPT ![s] = FALSE]
    /\ IF KeepsLateClaim THEN Receive(s) ELSE UNCHANGED <<held, received>>

\* The late claim found no job or failed.
\* trace: not observed (a claim that takes no row logs nothing; the trace spec takes it silently)
LateClaimEmpty(s) ==
    /\ late[s]
    /\ late' = [late EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<status, attempts, lockedBy, leaseLive, cancelReq, held, rowLock, work, received, writes>>

\* The two sweeps at the top of claim: expired + cancel requested, expired + exhausted.
\* FOR UPDATE SKIP LOCKED passes over a locked row. A claim that passes it changes nothing
\* here, so it is a stutter step, and a later claim takes the sweep.
Sweep ==
    /\ rowLock = None /\ status = "running" /\ ~leaseLive
    /\ \/ cancelReq /\ status' = "cancelled"
       \/ ~cancelReq /\ attempts >= MaxAttempts /\ status' = "failed"
    /\ lockedBy' = None
    /\ UNCHANGED <<attempts, leaseLive, cancelReq, held, late, rowLock, work, received, writes>>

\* Time passes past locked_until (a stalled handler, a GC pause).
\* trace: not observed (no emission point: time passes locked_until; the trace spec takes it silently)
Expire ==
    /\ status = "running" /\ leaseLive
    /\ leaseLive' = FALSE
    /\ UNCHANGED <<status, attempts, lockedBy, cancelReq, held, late, rowLock, work, received, writes>>

\* owned_lease_predicate, plus the attempt number in the fixed design.
Owns(s) ==
    /\ status = "running"
    /\ lockedBy = WorkerOf[s]
    /\ leaseLive
    /\ Design # "current" => attempts = held[s]

\* finish_on for a success also requires cancel_requested_at IS NULL: once a
\* cancellation is requested only Cancel or a permanent Fail can finish the
\* attempt.
CompleteOwns(s) == Owns(s) /\ ~cancelReq

\* record_failure refuses a retryable failure of a job with a cancellation
\* request, also on the last attempt: nobody wants the job to run again.
FailOwns(s, retry) == Owns(s) /\ ~(retry /\ cancelReq)

\* A slot gives its attempt up with an accepted write or a lost lease. After a
\* refused write the runner reads cancellation_requested and calls cancel with
\* the same lease (runner/attempt.rs `cancel_after_lost_transition`).
GiveUp(s, owned) ==
    held' = IF owned \/ ~cancelReq THEN [held EXCEPT ![s] = 0] ELSE held

Record(s, kind) == writes' = writes \cup
    {[slot |-> s, attempt |-> held[s], latest |-> attempts, kind |-> kind]}

\* An UPDATE of the row waits for the transaction that holds its lock.
RowFree(s) == rowLock \in {None, s}

\* The handler's transaction ends: it commits, or it rolls back when the runner
\* drops the handler.
EndWork(s) ==
    /\ work' = [work EXCEPT ![s] = "none"]
    /\ rowLock' = IF rowLock = s THEN None ELSE rowLock

LockRow(s) == rowLock = None /\ rowLock' = s

\* check_lease_held_in_transaction: the handler writes a result that commits
\* before the job completes. The row lock lasts until that commit.
\* trace: not observed (the check changes no row; the trace spec takes it silently)
Check(s) ==
    /\ held[s] > 0
    /\ work[s] = "none"
    /\ CompleteOwns(s)
    /\ LockRow(s)
    /\ work' = [work EXCEPT ![s] = "short"]
    /\ UNCHANGED <<status, attempts, lockedBy, leaseLive, cancelReq, held, late, received, writes>>

\* That transaction commits, also when the lease expired since the check.
\* trace: not observed (the product commits its own rows; the trace spec takes it silently)
CommitResult(s) ==
    /\ work[s] = "short"
    /\ EndWork(s)
    /\ Record(s, "result")
    /\ UNCHANGED <<status, attempts, lockedBy, leaseLive, cancelReq, held, late, received>>

\* check_lease_held_without_lock: the handler begins work that outlasts the
\* lease it checked. Its result is written by Complete, in the same transaction.
\* trace: not observed (the check changes no row; the trace spec takes it silently)
CheckWithoutLock(s) ==
    /\ held[s] > 0
    /\ work[s] = "none"
    /\ CompleteOwns(s)
    /\ IF Design = "check_locks" THEN LockRow(s) ELSE UNCHANGED rowLock
    /\ work' = [work EXCEPT ![s] = "long"]
    /\ UNCHANGED <<status, attempts, lockedBy, leaseLive, cancelReq, held, late, received, writes>>

\* heartbeat: the runner renews the lease on its own connection. A long piece of
\* work ends only after a renewal. A refused renewal ends the attempt.
Extend(s) ==
    /\ held[s] > 0
    /\ rowLock = None
    /\ work' = IF Owns(s) /\ work[s] # "long" THEN work ELSE [work EXCEPT ![s] = "none"]
    /\ held' = IF Owns(s) THEN held ELSE [held EXCEPT ![s] = 0]
    /\ UNCHANGED <<status, attempts, lockedBy, leaseLive, cancelReq, late, rowLock, received, writes>>

\* complete / complete_in_transaction.
Complete(s) ==
    /\ held[s] > 0
    /\ work[s] # "long"
    /\ RowFree(s)
    /\ EndWork(s)
    /\ IF CompleteOwns(s)
       THEN /\ status' = "succeeded" /\ lockedBy' = None
            /\ cancelReq' = FALSE
            /\ Record(s, "succeeded")
       ELSE UNCHANGED <<status, lockedBy, cancelReq, writes>>
    /\ GiveUp(s, CompleteOwns(s))
    /\ UNCHANGED <<attempts, leaseLive, late, received>>

\* record_failure with retry: pending while attempts remain, else failed.
Fail(s, retry) ==
    /\ held[s] > 0
    /\ RowFree(s)
    /\ EndWork(s)
    /\ IF FailOwns(s, retry)
       THEN /\ status' = IF retry /\ attempts < MaxAttempts THEN "pending" ELSE "failed"
            /\ lockedBy' = None
            /\ cancelReq' = FALSE
            /\ Record(s, IF status' = "failed" THEN "failed" ELSE "retry")
       ELSE UNCHANGED <<status, lockedBy, cancelReq, writes>>
    /\ GiveUp(s, FailOwns(s, retry))
    /\ UNCHANGED <<attempts, leaseLive, late, received>>

\* cancel: the handler saw cancellation_requested and stops.
Cancel(s) ==
    /\ held[s] > 0
    /\ cancelReq
    /\ RowFree(s)
    /\ EndWork(s)
    /\ IF Owns(s)
       THEN /\ status' = "cancelled" /\ lockedBy' = None /\ cancelReq' = FALSE
            /\ Record(s, "cancelled")
       ELSE UNCHANGED <<status, lockedBy, cancelReq, writes>>
    /\ held' = [held EXCEPT ![s] = 0]
    /\ UNCHANGED <<attempts, leaseLive, late, received>>

\* request_cancellation (cancellation_assignments). Repeating the request on a
\* running job only moves cancel_requested_at, which the model does not track.
RequestCancel ==
    /\ status \in {"pending", "running"}
    /\ rowLock = None
    /\ IF status = "pending"
       THEN status' = "cancelled" /\ cancelReq' = FALSE /\ lockedBy' = None
       ELSE cancelReq' = TRUE /\ UNCHANGED <<status, lockedBy>>
    /\ UNCHANGED <<attempts, leaseLive, held, late, rowLock, work, received, writes>>

Release(s) == Complete(s) \/ (\E r \in BOOLEAN : Fail(s, r)) \/ Cancel(s)

\* The store call that records the outcome failed (PostgreSQL down), so the
\* slot drops its attempt without a write: runner/attempt.rs `process_in_span`,
\* `Unsettled::Store`. The row keeps its lease until it expires.
\* trace: not observed (no emission point: the attempt is dropped when the store call that records its outcome fails; the trace spec takes it silently)
Abandon(s) ==
    /\ held[s] # 0
    /\ held' = [held EXCEPT ![s] = 0]
    /\ EndWork(s)
    /\ UNCHANGED <<status, attempts, lockedBy, leaseLive, cancelReq, late, received, writes>>

Next ==
    \/ \E s \in Slots :
        \/ Claim(s) \/ Check(s) \/ CommitResult(s) \/ CheckWithoutLock(s)
        \/ Extend(s) \/ Release(s) \/ Abandon(s)
        \/ StopWaiting(s) \/ LateClaim(s) \/ LateClaimEmpty(s)
    \/ Sweep \/ Expire \/ RequestCancel

\* Some idle slot eventually claims a claimable job, and the runner of a slot
\* that holds an attempt keeps renewing its lease. An attempt between two pieces
\* of work eventually ends, so a handler does not begin new work forever, but
\* nothing makes it end during the work. A short transaction commits. Workers
\* keep claiming, so a sweep that stays possible happens. Expiry and
\* cancellation are not fair; they may never happen.
Fairness ==
    /\ WF_vars(\E s \in Slots : Claim(s) \/ LateClaim(s))
    /\ WF_vars(Sweep)
    /\ \A s \in Slots : WF_vars(Extend(s)) /\ WF_vars(CommitResult(s))
                       /\ SF_vars(work[s] # "long" /\ Release(s))

Spec == Init /\ [][Next]_vars
FairSpec == Spec /\ Fairness

(* Safety *)

\* Every owned write (success, failure, retry, cancel) and every result that
\* committed before its job completed came from the latest attempt. This is
\* "succeeded implies completed by the latest attempt", applied to all of them.
WriteByLatestAttempt == \A w \in writes : w.attempt = w.latest

\* At most one terminal write per lease (attempt number).
OneTerminalWritePerLease ==
    \A w1, w2 \in writes :
        (w1.attempt = w2.attempt /\ w1.kind \in Terminal /\ w2.kind \in Terminal) => w1 = w2

AttemptsBounded == attempts <= MaxAttempts

\* A cancellation request is never lost: only the end of the job clears it, and
\* no attempt starts after it.
CancelNeverLost ==
    [][/\ (cancelReq /\ ~cancelReq') => status' \in Terminal
       /\ cancelReq => attempts' = attempts]_vars

\* While a transaction holds the row lock, no other statement writes the row.
LockedRowUnchanged ==
    [][(rowLock # None /\ rowLock' = rowLock)
        => UNCHANGED <<status, attempts, lockedBy, cancelReq>>]_vars

\* Every attempt the row counts reached a slot that can run it. A job never
\* uses up its attempts on claims nobody received.
EveryAttemptReceived == received = attempts

(* Inductive invariant, checked by models/apalache.sh for any trace length at
   the constants of CInit. *)

\* The constants of JobLease.cfg.
CInit ==
    /\ Slots = {"s1", "s2", "s3"}
    /\ MaxAttempts = 3
    /\ Design = "fixed"

WriteKinds == Terminal \cup {"retry", "result"}

TypeInv ==
    /\ TypeOK
    /\ lockedBy \in {None, "w1", "w2"}
    /\ writes \subseteq [slot : Slots, attempt : 0..MaxAttempts,
                         latest : 0..MaxAttempts, kind : WriteKinds]

\* A terminal write ends the job: no status leaves Terminal, so no slot owns
\* the lease again and no second terminal write can follow.
TerminalWriteEndsJob ==
    \A w \in writes : w.kind \in Terminal => status \in Terminal

LateSlotIsIdle == \A s \in Slots : late[s] => held[s] = 0

\* Only an attempt has a transaction open. Exactly the short ones hold the row
\* lock, and no other attempt starts meanwhile.
LockCoversShortWork ==
    \A s \in Slots :
        /\ work[s] # "none" => held[s] > 0
        /\ rowLock = s <=> work[s] = "short"
        /\ work[s] = "short" => held[s] = attempts

IndInv ==
    /\ TypeInv
    /\ WriteByLatestAttempt
    /\ OneTerminalWritePerLease
    /\ AttemptsBounded
    /\ EveryAttemptReceived
    /\ LateSlotIsIdle
    /\ LockCoversShortWork
    /\ TerminalWriteEndsJob

\* Known bad: without TerminalWriteEndsJob the invariant is not inductive, so
\* models/apalache.sh must find a counterexample to induction.
IndInvWeakened ==
    /\ TypeInv
    /\ WriteByLatestAttempt
    /\ OneTerminalWritePerLease
    /\ AttemptsBounded
    /\ EveryAttemptReceived
    /\ LateSlotIsIdle
    /\ LockCoversShortWork

\* Every state of the types above that satisfies IndInv.
IndInit ==
    /\ status \in {"pending", "running"} \cup Terminal
    /\ attempts \in 0..MaxAttempts
    /\ lockedBy \in {None, "w1", "w2"}
    /\ leaseLive \in BOOLEAN
    /\ cancelReq \in BOOLEAN
    /\ held \in [Slots -> 0..MaxAttempts]
    /\ late \in [Slots -> BOOLEAN]
    /\ rowLock \in Slots \cup {None}
    /\ work \in [Slots -> {"none", "short", "long"}]
    /\ received \in 0..MaxAttempts
    /\ writes \in SUBSET [slot : Slots, attempt : 0..MaxAttempts,
                          latest : 0..MaxAttempts, kind : WriteKinds]
    /\ IndInv

IndInitWeakened ==
    /\ status \in {"pending", "running"} \cup Terminal
    /\ attempts \in 0..MaxAttempts
    /\ lockedBy \in {None, "w1", "w2"}
    /\ leaseLive \in BOOLEAN
    /\ cancelReq \in BOOLEAN
    /\ held \in [Slots -> 0..MaxAttempts]
    /\ late \in [Slots -> BOOLEAN]
    /\ rowLock \in Slots \cup {None}
    /\ work \in [Slots -> {"none", "short", "long"}]
    /\ received \in 0..MaxAttempts
    /\ writes \in SUBSET [slot : Slots, attempt : 0..MaxAttempts,
                          latest : 0..MaxAttempts, kind : WriteKinds]
    /\ IndInvWeakened

\* The safety invariants of JobLease.cfg follow from IndInv.
Safety ==
    /\ TypeOK
    /\ WriteByLatestAttempt
    /\ OneTerminalWritePerLease
    /\ AttemptsBounded
    /\ EveryAttemptReceived

\* Apalache must find an IndInit state that violates this, so IndInit is not
\* empty and reaches a running job with earlier writes and a busy slot.
IndInitIsEmpty ==
    ~(status = "running" /\ writes # {} /\ \E s \in Slots : held[s] > 0)

(* Liveness: a pending job is eventually claimed or cancelled. *)
PendingEventuallyClaimed == (status = "pending") ~> (status # "pending")

\* An expired job that can not run again ends, also when a claim passed its row
\* while a transaction held it.
ExpiredJobEnds ==
    (status = "running" /\ ~leaseLive /\ (cancelReq \/ attempts >= MaxAttempts))
        ~> (status \in Terminal)

\* An attempt ends, also when its work outlasts one lease.
RunEnds == \A s \in Slots : (held[s] > 0) ~> (held[s] = 0)

=============================================================================
