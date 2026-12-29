------------------------------ MODULE JobLease ------------------------------
\* M-02: the lease and attempt fence of one job_outbox row.
\* Guards: rust/crates/baukit-jobs/src/lease.rs
\* Mutant: models/JobLease/JobLease.tla: `/\ Design # "current" => number = RowNumber` -> `/\ TRUE`
\* Mutant: models/JobLease/JobLease.tla: `FailOwns(s, retry) == Owns(s) /\ ~(retry /\ cancelReq)` -> `FailOwns(s, retry) == Owns(s)`
\* Mutant: models/JobLease/JobLease.tla: `IF Design = "check_locks"` -> `IF TRUE`
\* Mutant: models/JobLease/JobLease.tla: `/\ LockRow(s)` -> `/\ UNCHANGED rowLock`
\* Mutant: models/JobLease/JobLease.tla: `IF CompleteOwns(s)` -> `IF TRUE`
\* Mutant: models/JobLease/JobLease.tla: `/\ rowLock = None /\ status = "running" /\ ~leaseLive` -> `/\ status = "running" /\ ~leaseLive`
\* Mutant: models/JobLease/JobLease.tla: `\/ ~cancelReq /\ attempts >= MaxAttempts /\ status' = "failed"` -> `\/ FALSE /\ status' = "failed"`
\* Mutant: models/JobLease/JobLease.tla: `IF ReleaseOwns(s)` -> `IF TRUE`
\* Mutant: models/JobLease/JobLease.tla: `ReleaseOwns(s) == Owns(s) /\ ~cancelReq` -> `ReleaseOwns(s) == Owns(s)`
\* Mutant: models/JobLease/JobLease.tla: `IF consume /\ attempts >= MaxAttempts THEN "failed" ELSE "pending"` -> `"pending"`
\* Mutant: models/JobLease/JobLease.tla: `/\ claims' = claims + 1` -> `/\ claims' = attempts + 1`
\* Mutant: models/JobLease/JobLease.tla: `IF Design = "requeue_resets" THEN 0 ELSE claims` -> `0`
\* Omits: rust/crates/baukit-jobs/src/store.rs::cleanup_terminal_jobs (deletes ended rows, which no slot can claim)
\* Omits: rust/crates/baukit-jobs/src/store.rs::request_cancellation_by_key_on (sets the same columns as `RequestCancel`, for the rows with one key)
\* Omits: rust/crates/baukit-jobs/src/store.rs::request_cancellation_by_key_prefix_on (sets the same columns as `RequestCancel`, for the rows with one key prefix)
\* Omits: rust/crates/baukit-jobs/src/store/enqueue.rs::enqueue_deduplicated_on (decides whether a row is created, and the model starts with the row)
\* Omits: rust/crates/baukit-jobs/src/store/lease.rs::complete_lease_despite_cancellation_in_transaction (ErasureSaga models it)
\* Synced: 13a976cffa8513e4e97ccf78a95ca6dca553f8aa
(* One job_outbox row, runner slots that share a worker id, lease expiry and
   renewal, cancellation, releases, a requeue after a failure, work that outlives
   its attempt, and the row lock of a handler's open transaction. See README.md
   for the mapping to baukit-jobs. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    \* Runner concurrency slots; "s3" belongs to a second runner.
    \* @type: Set(Str);
    Slots,
    \* @type: Int;
    MaxAttempts,
    \* Releases and requeues give attempts back only while the claims stay within
    \* this bound. It keeps the state space finite; the store has no such bound.
    \* @type: Int;
    MaxClaims,
    \* "current": lease predicate is worker id + expiry.
    \* "lost_claim": "fixed", but a slot drops a claim that outlives its
    \*            timeout and starts another one.
    \* "check_locks": "fixed", but work that outlasts the lease begins with the
    \*            check that locks the row until its transaction ends.
    \* "attempt_fence": the lease carries `attempts`, which a release and a
    \*            requeue lower again.
    \* "requeue_resets": "fixed", but a requeue starts the claim counter over.
    \* "fixed":   the lease carries the claim counter, which only grows. Every
    \*            owned write compares it, and a slot keeps the claim it stopped
    \*            waiting for as its only one.
    \* @type: Str;
    Design

ASSUME
    /\ Design \in {"current", "lost_claim", "check_locks", "attempt_fence", "requeue_resets", "fixed"}
    /\ MaxAttempts \in Nat \ {0}
    /\ MaxClaims \in Nat /\ MaxClaims >= MaxAttempts

\* Slots of one runner share its worker id.
WorkerOf == [s \in Slots |-> IF s = "s3" THEN "w2" ELSE "w1"]

None == "none"
Terminal == {"succeeded", "failed", "cancelled"}
NoWork == [worker |-> None, number |-> 0]

VARIABLES
    \* pending, running, succeeded, failed, cancelled
    \* @type: Str;
    status,
    \* job_outbox.attempts
    \* @type: Int;
    attempts,
    \* job_outbox.claims
    \* @type: Int;
    claims,
    \* worker id or None
    \* @type: Str;
    lockedBy,
    \* locked_until > now
    \* @type: Bool;
    leaseLive,
    \* cancel_requested_at IS NOT NULL
    \* @type: Bool;
    cancelReq,
    \* slot -> the number in the lease it holds, 0 when idle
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
    \* the lease of work that a handler started and that went on after its attempt
    \* ended with a release or a failure, or NoWork
    \* @type: { worker: Str, number: Int };
    detached,
    \* attempts that some slot received from its claim
    \* @type: Int;
    received,
    \* the slot that received the newest claim, or None when no slot did or that
    \* slot ended its attempt
    \* @type: Str;
    newest,
    \* the terminal writes so far, and every other owned write or committed result
    \* of a slot that did not hold the newest claim: set of [slot, number, newest, kind]
    \* @type: Set({ slot: Str, number: Int, newest: Bool, kind: Str });
    writes

vars == <<status, attempts, claims, lockedBy, leaseLive, cancelReq, held, late, rowLock, work, detached, received, newest, writes>>

TypeOK ==
    /\ status \in {"pending", "running"} \cup Terminal
    /\ attempts \in 0..MaxAttempts
    /\ claims \in 0..MaxClaims
    /\ held \in [Slots -> 0..MaxClaims]
    /\ late \in [Slots -> BOOLEAN]
    /\ rowLock \in Slots \cup {None}
    /\ work \in [Slots -> {"none", "short", "long"}]
    /\ detached \in [worker : {None, "w1", "w2"}, number : 0..MaxClaims]
    /\ received \in 0..MaxAttempts
    /\ newest \in Slots \cup {None}

Init ==
    /\ status = "pending"
    /\ attempts = 0
    /\ claims = 0
    /\ lockedBy = None
    /\ leaseLive = FALSE
    /\ cancelReq = FALSE
    /\ held = [s \in Slots |-> 0]
    /\ late = [s \in Slots |-> FALSE]
    /\ rowLock = None
    /\ work = [s \in Slots |-> "none"]
    /\ detached = NoWork
    /\ received = 0
    /\ newest = None
    /\ writes = {}

\* The column that a lease carries and an owned write compares.
RowNumber == IF Design = "attempt_fence" THEN attempts ELSE claims

\* claim: the candidate CTE plus UPDATE ... attempts = attempts + 1, claims = claims + 1.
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
    /\ claims' = claims + 1
    /\ lockedBy' = WorkerOf[s]
    /\ leaseLive' = TRUE
    /\ UNCHANGED <<cancelReq, rowLock, work, detached, writes>>

Receive(s) ==
    /\ held' = [held EXCEPT ![s] = RowNumber + 1]
    /\ received' = received + 1
    /\ newest' = s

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
    /\ UNCHANGED <<status, attempts, claims, lockedBy, leaseLive, cancelReq, held, rowLock, work, detached, received, newest, writes>>

\* The late claim commits. A slot that dropped it never learns of its lease.
LateClaim(s) ==
    /\ late[s]
    /\ TakeRow(s)
    /\ late' = [late EXCEPT ![s] = FALSE]
    /\ IF KeepsLateClaim THEN Receive(s) ELSE newest' = None /\ UNCHANGED <<held, received>>

\* The late claim found no job or failed.
\* trace: not observed (a claim that takes no row logs nothing; the trace spec takes it silently)
LateClaimEmpty(s) ==
    /\ late[s]
    /\ late' = [late EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<status, attempts, claims, lockedBy, leaseLive, cancelReq, held, rowLock, work, detached, received, newest, writes>>

\* The two sweeps at the top of claim: expired + cancel requested, expired + exhausted.
\* FOR UPDATE SKIP LOCKED passes over a locked row. A claim that passes it changes nothing
\* here, so it is a stutter step, and a later claim takes the sweep.
Sweep ==
    /\ rowLock = None /\ status = "running" /\ ~leaseLive
    /\ \/ cancelReq /\ status' = "cancelled"
       \/ ~cancelReq /\ attempts >= MaxAttempts /\ status' = "failed"
    /\ lockedBy' = None
    /\ UNCHANGED <<attempts, claims, leaseLive, cancelReq, held, late, rowLock, work, detached, received, newest, writes>>

\* Time passes past locked_until (a stalled handler, a GC pause).
\* trace: not observed (no emission point: time passes locked_until; the trace spec takes it silently)
Expire ==
    /\ status = "running" /\ leaseLive
    /\ leaseLive' = FALSE
    /\ UNCHANGED <<status, attempts, claims, lockedBy, cancelReq, held, late, rowLock, work, detached, received, newest, writes>>

\* owned_lease_predicate, for a lease with this worker and number.
RowOwned(worker, number) ==
    /\ status = "running"
    /\ lockedBy = worker
    /\ leaseLive
    /\ Design # "current" => number = RowNumber

Owns(s) == RowOwned(WorkerOf[s], held[s])

\* finish_on for a success also requires cancel_requested_at IS NULL: once a
\* cancellation is requested only Cancel or a permanent Fail can finish the
\* attempt.
CompleteOwns(s) == Owns(s) /\ ~cancelReq

\* record_failure refuses a retryable failure of a job with a cancellation
\* request, also on the last attempt: nobody wants the job to run again.
FailOwns(s, retry) == Owns(s) /\ ~(retry /\ cancelReq)

\* release_on refuses a job with a cancellation request too.
ReleaseOwns(s) == Owns(s) /\ ~cancelReq

\* A slot gives its attempt up with an accepted write or a lost lease. After a
\* refused write the runner reads cancellation_requested and calls cancel with
\* the same lease (runner/attempt.rs `cancel_after_lost_transition`).
GiveUp(s, owned) ==
    /\ held' = IF owned \/ ~cancelReq THEN [held EXCEPT ![s] = 0] ELSE held
    /\ newest' = IF owned THEN None ELSE newest

\* The job is pending again or failed, and work that the handler started may go
\* on with the lease of that attempt. The runner cancels the attempt's token, and
\* nothing makes the work look at it.
MayDetach(s, owned) ==
    \/ UNCHANGED detached
    \/ owned /\ detached' = [worker |-> WorkerOf[s], number |-> held[s]]

\* A write that ends no job and comes from the newest claim breaks no property.
\* It is not kept, because a job can be released any number of times.
Record(s, kind) ==
    writes' = IF newest = s /\ kind \notin Terminal THEN writes
              ELSE writes \cup {[slot |-> s, number |-> held[s], newest |-> newest = s, kind |-> kind]}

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
    /\ UNCHANGED <<status, attempts, claims, lockedBy, leaseLive, cancelReq, held, late, detached, received, newest, writes>>

\* That transaction commits, also when the lease expired since the check.
\* trace: not observed (the product commits its own rows; the trace spec takes it silently)
CommitResult(s) ==
    /\ work[s] = "short"
    /\ EndWork(s)
    /\ Record(s, "result")
    /\ UNCHANGED <<status, attempts, claims, lockedBy, leaseLive, cancelReq, held, late, detached, received, newest>>

\* check_lease_held_without_lock: the handler begins work that outlasts the
\* lease it checked. Its result is written by Complete, in the same transaction.
\* trace: not observed (the check changes no row; the trace spec takes it silently)
CheckWithoutLock(s) ==
    /\ held[s] > 0
    /\ work[s] = "none"
    /\ CompleteOwns(s)
    /\ IF Design = "check_locks" THEN LockRow(s) ELSE UNCHANGED rowLock
    /\ work' = [work EXCEPT ![s] = "long"]
    /\ UNCHANGED <<status, attempts, claims, lockedBy, leaseLive, cancelReq, held, late, detached, received, newest, writes>>

\* heartbeat: the runner renews the lease on its own connection. A long piece of
\* work ends only after a renewal. A refused renewal ends the attempt.
Extend(s) ==
    /\ held[s] > 0
    /\ rowLock = None
    /\ work' = IF Owns(s) /\ work[s] # "long" THEN work ELSE [work EXCEPT ![s] = "none"]
    /\ held' = IF Owns(s) THEN held ELSE [held EXCEPT ![s] = 0]
    /\ UNCHANGED <<status, attempts, claims, lockedBy, leaseLive, cancelReq, late, rowLock, detached, received, newest, writes>>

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
    /\ UNCHANGED <<attempts, claims, leaseLive, late, detached, received>>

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
    /\ MayDetach(s, FailOwns(s, retry))
    /\ UNCHANGED <<attempts, claims, leaseLive, late, received>>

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
    /\ newest' = IF Owns(s) THEN None ELSE newest
    /\ UNCHANGED <<attempts, claims, leaseLive, late, detached, received>>

\* request_cancellation (cancellation_assignments). Repeating the request on a
\* running job only moves cancel_requested_at, which the model does not track.
RequestCancel ==
    /\ status \in {"pending", "running"}
    /\ rowLock = None
    /\ IF status = "pending"
       THEN status' = "cancelled" /\ cancelReq' = FALSE /\ lockedBy' = None
       ELSE cancelReq' = TRUE /\ UNCHANGED <<status, lockedBy>>
    /\ UNCHANGED <<attempts, claims, leaseLive, held, late, rowLock, work, detached, received, newest, writes>>

MayGiveBack(attemptsAfter) == claims + MaxAttempts - attemptsAfter <= MaxClaims

\* release: a deferral or a shutdown gives the job back to pending. The attempt
\* does not count, so `attempts` goes down again and `claims` stays. A deferral
\* past the limit of the runner consumes the attempt, and the last attempt then
\* fails. The runner also releases a claim that no handler ran.
Release(s, consume) ==
    /\ held[s] > 0
    /\ RowFree(s)
    /\ EndWork(s)
    /\ IF ReleaseOwns(s)
       THEN /\ status' = IF consume /\ attempts >= MaxAttempts THEN "failed" ELSE "pending"
            /\ lockedBy' = None
            /\ IF consume
               THEN UNCHANGED <<attempts, received>>
               ELSE /\ MayGiveBack(attempts - 1)
                    /\ attempts' = attempts - 1 /\ received' = received - 1
            /\ Record(s, IF status' = "failed" THEN "failed" ELSE "release")
       ELSE UNCHANGED <<status, attempts, lockedBy, received, writes>>
    /\ GiveUp(s, ReleaseOwns(s))
    /\ MayDetach(s, ReleaseOwns(s))
    /\ UNCHANGED <<claims, leaseLive, cancelReq, late>>

\* requeue_failed: an operator starts a failed job over with all its attempts.
Requeue ==
    /\ status = "failed"
    /\ rowLock = None
    /\ MayGiveBack(0)
    /\ status' = "pending"
    /\ attempts' = 0
    /\ received' = 0
    /\ claims' = IF Design = "requeue_resets" THEN 0 ELSE claims
    /\ UNCHANGED <<lockedBy, leaseLive, cancelReq, held, late, rowLock, work, detached, newest, writes>>

\* complete_in_transaction by work whose attempt ended. Its other owned writes
\* have the same predicate.
CompleteDetached ==
    /\ detached # NoWork
    /\ rowLock = None
    /\ IF RowOwned(detached.worker, detached.number) /\ ~cancelReq
       THEN /\ status' = "succeeded" /\ lockedBy' = None
            /\ writes' = writes \cup
                   {[slot |-> "detached", number |-> detached.number, newest |-> FALSE, kind |-> "succeeded"]}
       ELSE UNCHANGED <<status, lockedBy, writes>>
    /\ detached' = NoWork
    /\ UNCHANGED <<attempts, claims, leaseLive, cancelReq, held, late, rowLock, work, received, newest>>

Finish(s) ==
    \/ Complete(s) \/ Cancel(s)
    \/ \E choice \in BOOLEAN : Fail(s, choice) \/ Release(s, choice)

\* The store call that records the outcome failed (PostgreSQL down), so the
\* slot drops its attempt without a write: runner/attempt.rs `process_in_span`,
\* `Unsettled::Store`. The row keeps its lease until it expires.
\* trace: not observed (no emission point: the attempt is dropped when the store call that records its outcome fails; the trace spec takes it silently)
Abandon(s) ==
    /\ held[s] # 0
    /\ held' = [held EXCEPT ![s] = 0]
    /\ EndWork(s)
    /\ UNCHANGED <<status, attempts, claims, lockedBy, leaseLive, cancelReq, late, detached, received, newest, writes>>

Next ==
    \/ \E s \in Slots :
        \/ Claim(s) \/ Check(s) \/ CommitResult(s) \/ CheckWithoutLock(s)
        \/ Extend(s) \/ Finish(s) \/ Abandon(s)
        \/ StopWaiting(s) \/ LateClaim(s) \/ LateClaimEmpty(s)
    \/ Sweep \/ Expire \/ RequestCancel \/ Requeue \/ CompleteDetached

\* Some idle slot eventually claims a claimable job, and the runner of a slot
\* that holds an attempt keeps renewing its lease, also when other transactions
\* lock the row again and again. An attempt between two pieces
\* of work eventually ends, so a handler does not begin new work forever, but
\* nothing makes it end during the work. A short transaction commits. Workers
\* keep claiming, so a sweep that stays possible happens. Expiry, cancellation,
\* a requeue and detached work are not fair; they may never happen.
Fairness ==
    /\ WF_vars(\E s \in Slots : Claim(s) \/ LateClaim(s))
    /\ WF_vars(Sweep)
    /\ \A s \in Slots : SF_vars(Extend(s)) /\ WF_vars(CommitResult(s))
                       /\ SF_vars(work[s] # "long" /\ Finish(s))

Spec == Init /\ [][Next]_vars
FairSpec == Spec /\ Fairness

(* Safety *)

\* Every owned write (success, failure, retry, release, cancel) and every result
\* that committed before its job completed came from the slot with the newest
\* claim. The model tracks that slot itself, so the property does not rest on the
\* number that the store compares.
WriteByLatestAttempt == \A w \in writes : w.newest

\* At most one terminal write per claim. A requeue lets a job end again, and
\* then another claim ends it.
OneTerminalWritePerLease ==
    \A w1, w2 \in writes :
        (w1.number = w2.number /\ w1.kind \in Terminal /\ w2.kind \in Terminal) => w1 = w2

AttemptsBounded == attempts <= MaxAttempts

\* A cancellation request is never lost: only the end of the job clears it, and
\* no attempt starts after it.
CancelNeverLost ==
    [][/\ (cancelReq /\ ~cancelReq') => status' \in Terminal
       /\ cancelReq => attempts' = attempts]_vars

\* The counter never goes down, so no two claims of a job share a number.
ClaimsOnlyGrow == [][claims' >= claims]_vars

\* While a transaction holds the row lock, no other statement writes the row.
LockedRowUnchanged ==
    [][(rowLock # None /\ rowLock' = rowLock)
        => UNCHANGED <<status, attempts, claims, lockedBy, cancelReq>>]_vars

\* Every attempt the row still counts reached a slot that can run it. A release
\* that gives its attempt back takes it out of both numbers. A job never uses up
\* its attempts on claims nobody received.
EveryAttemptReceived == received = attempts

(* Inductive invariant, checked by models/apalache.sh for any trace length at
   the constants of CInit. *)

\* The constants of JobLease.cfg.
CInit ==
    /\ Slots = {"s1", "s2", "s3"}
    /\ MaxAttempts = 2
    /\ MaxClaims = 4
    /\ Design = "fixed"

Writers == Slots \cup {"detached"}
WriteKinds == Terminal \cup {"retry", "release", "result"}

TypeInv ==
    /\ TypeOK
    /\ lockedBy \in {None, "w1", "w2"}
    /\ writes \subseteq [slot : Writers, number : 0..MaxClaims,
                         newest : BOOLEAN, kind : WriteKinds]

\* A terminal write ends the job for its claim: the job runs again only after a
\* requeue and a new claim, so no second terminal write has the same number.
TerminalWriteEndsJob ==
    \A w \in writes : w.kind \in Terminal =>
        w.number <= claims /\ (w.number = claims => status # "running")

\* The claims that the attempts left can still make stay within the bound.
ClaimsStayBounded == claims + MaxAttempts - attempts <= MaxClaims

\* Work that outlived its attempt never holds the number of a running job.
DetachedIsStale ==
    /\ detached.number <= claims
    /\ status = "running" => detached.number # claims

RunningJobHasAttempt == status = "running" => attempts > 0

LateSlotIsIdle == \A s \in Slots : late[s] => held[s] = 0

\* Only an attempt has a transaction open. Exactly the short ones hold the row
\* lock, and no other attempt starts meanwhile.
LockCoversShortWork ==
    \A s \in Slots :
        /\ work[s] # "none" => held[s] > 0
        /\ rowLock = s <=> work[s] = "short"
        /\ work[s] = "short" => held[s] = claims /\ status = "running"

\* While the job runs, its number belongs to the newest claim.
NumberIsNewestClaim ==
    \A s \in Slots :
        /\ held[s] <= claims
        /\ (status = "running" /\ held[s] > 0 /\ held[s] = claims) => newest = s

IndInv ==
    /\ TypeInv
    /\ WriteByLatestAttempt
    /\ OneTerminalWritePerLease
    /\ AttemptsBounded
    /\ EveryAttemptReceived
    /\ LateSlotIsIdle
    /\ LockCoversShortWork
    /\ NumberIsNewestClaim
    /\ ClaimsStayBounded
    /\ DetachedIsStale
    /\ RunningJobHasAttempt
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
    /\ NumberIsNewestClaim
    /\ ClaimsStayBounded
    /\ DetachedIsStale
    /\ RunningJobHasAttempt

\* Every state of the types above that satisfies IndInv.
IndInit ==
    /\ status \in {"pending", "running"} \cup Terminal
    /\ attempts \in 0..MaxAttempts
    /\ claims \in 0..MaxClaims
    /\ lockedBy \in {None, "w1", "w2"}
    /\ leaseLive \in BOOLEAN
    /\ cancelReq \in BOOLEAN
    /\ held \in [Slots -> 0..MaxClaims]
    /\ late \in [Slots -> BOOLEAN]
    /\ rowLock \in Slots \cup {None}
    /\ work \in [Slots -> {"none", "short", "long"}]
    /\ detached \in [worker : {None, "w1", "w2"}, number : 0..MaxClaims]
    /\ received \in 0..MaxAttempts
    /\ newest \in Slots \cup {None}
    /\ writes \in SUBSET [slot : Writers, number : 0..MaxClaims,
                          newest : BOOLEAN, kind : WriteKinds]
    /\ IndInv

IndInitWeakened ==
    /\ status \in {"pending", "running"} \cup Terminal
    /\ attempts \in 0..MaxAttempts
    /\ claims \in 0..MaxClaims
    /\ lockedBy \in {None, "w1", "w2"}
    /\ leaseLive \in BOOLEAN
    /\ cancelReq \in BOOLEAN
    /\ held \in [Slots -> 0..MaxClaims]
    /\ late \in [Slots -> BOOLEAN]
    /\ rowLock \in Slots \cup {None}
    /\ work \in [Slots -> {"none", "short", "long"}]
    /\ detached \in [worker : {None, "w1", "w2"}, number : 0..MaxClaims]
    /\ received \in 0..MaxAttempts
    /\ newest \in Slots \cup {None}
    /\ writes \in SUBSET [slot : Writers, number : 0..MaxClaims,
                          newest : BOOLEAN, kind : WriteKinds]
    /\ IndInvWeakened

\* The safety invariants of JobLease.cfg follow from IndInv.
Safety ==
    /\ TypeOK
    /\ WriteByLatestAttempt
    /\ OneTerminalWritePerLease
    /\ AttemptsBounded
    /\ EveryAttemptReceived

\* Apalache must find an IndInit state that violates this, so IndInit is not
\* empty and holds a running job after a lost or failed attempt, with a busy slot.
IndInitIsEmpty ==
    ~(status = "running" /\ attempts > 1 /\ \E s \in Slots : held[s] > 0)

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
