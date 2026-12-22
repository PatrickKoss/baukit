------------------------------ MODULE JobLease ------------------------------
\* M-02: the lease and attempt fence of one job_outbox row.
\* Guards: rust/crates/baukit-jobs/src/lease.rs
\* Mutant: models/JobLease/JobLease.tla: `/\ Design # "current" => attempts = held[s]` -> `/\ TRUE`
\* Mutant: models/JobLease/JobLease.tla: `FailOwns(s, retry) == Owns(s) /\ ~(retry /\ cancelReq)` -> `FailOwns(s, retry) == Owns(s)`
\* Omits: rust/crates/baukit-jobs/src/store/lease.rs::heartbeat_on (a renewal only moves the end of a live lease, and `Expire` may happen at any time or never)
\* Omits: rust/crates/baukit-jobs/src/store/lease.rs::release_on (a deferral or a shutdown gives the job back, under the same lease predicate as `Complete`)
\* Omits: rust/crates/baukit-jobs/src/runner.rs::release_claimed (gives back a claim that no handler ran, through `release_on`)
\* Omits: rust/crates/baukit-jobs/src/store/requeue.rs::requeue_failed_on (an operator starts a failed job again, which holds no lease)
\* Omits: rust/crates/baukit-jobs/src/store.rs::cleanup_terminal_jobs (deletes ended rows, which no slot can claim)
\* Omits: rust/crates/baukit-jobs/src/store.rs::request_cancellation_by_key_on (sets the same columns as `RequestCancel`, for the rows with one key)
\* Omits: rust/crates/baukit-jobs/src/store.rs::request_cancellation_by_key_prefix_on (sets the same columns as `RequestCancel`, for the rows with one key prefix)
\* Omits: rust/crates/baukit-jobs/src/store/enqueue.rs::enqueue_deduplicated_on (decides whether a row is created, and the model starts with the row)
\* Omits: rust/crates/baukit-jobs/src/store.rs::check_lease_held_in_transaction (reads the row and writes nothing)
\* Omits: rust/crates/baukit-jobs/src/store/lease.rs::complete_lease_despite_cancellation_in_transaction (ErasureSaga models it)
\* Synced: 83a0ac0effd6e0904d7e704e34f62cd1d5408f59
(* One job_outbox row, runner slots that share a worker id, lease expiry,
   cancellation. See README.md for the mapping to baukit-jobs. *)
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
    \* "fixed":   the attempt number is part of every terminal write, and a slot
    \*            keeps the claim it stopped waiting for as its only one.
    \* @type: Str;
    Design

ASSUME Design \in {"current", "lost_claim", "fixed"} /\ MaxAttempts \in Nat \ {0}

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
    \* attempts that some slot received from its claim
    \* @type: Int;
    received,
    \* owned writes so far: set of [slot, attempt, latest, kind]
    \* @type: Set({ slot: Str, attempt: Int, latest: Int, kind: Str });
    writes

vars == <<status, attempts, lockedBy, leaseLive, cancelReq, held, late, received, writes>>

TypeOK ==
    /\ status \in {"pending", "running"} \cup Terminal
    /\ attempts \in 0..MaxAttempts
    /\ held \in [Slots -> 0..MaxAttempts]
    /\ late \in [Slots -> BOOLEAN]
    /\ received \in 0..MaxAttempts

Init ==
    /\ status = "pending"
    /\ attempts = 0
    /\ lockedBy = None
    /\ leaseLive = FALSE
    /\ cancelReq = FALSE
    /\ held = [s \in Slots |-> 0]
    /\ late = [s \in Slots |-> FALSE]
    /\ received = 0
    /\ writes = {}

\* claim: the candidate CTE plus UPDATE ... attempts = attempts + 1.
Claimable ==
    /\ attempts < MaxAttempts
    /\ ~cancelReq
    /\ \/ status = "pending"
       \/ status = "running" /\ ~leaseLive

TakeRow(s) ==
    /\ Claimable
    /\ status' = "running"
    /\ attempts' = attempts + 1
    /\ lockedBy' = WorkerOf[s]
    /\ leaseLive' = TRUE
    /\ UNCHANGED <<cancelReq, writes>>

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
    /\ UNCHANGED <<status, attempts, lockedBy, leaseLive, cancelReq, held, received, writes>>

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
    /\ UNCHANGED <<status, attempts, lockedBy, leaseLive, cancelReq, held, received, writes>>

\* The two sweeps at the top of claim: expired + cancel requested, expired + exhausted.
Sweep ==
    /\ status = "running" /\ ~leaseLive
    /\ \/ cancelReq /\ status' = "cancelled"
       \/ ~cancelReq /\ attempts >= MaxAttempts /\ status' = "failed"
    /\ lockedBy' = None
    /\ UNCHANGED <<attempts, leaseLive, cancelReq, held, late, received, writes>>

\* Time passes past locked_until (a stalled handler, a GC pause).
\* trace: not observed (no emission point: time passes locked_until; the trace spec takes it silently)
Expire ==
    /\ status = "running" /\ leaseLive
    /\ leaseLive' = FALSE
    /\ UNCHANGED <<status, attempts, lockedBy, cancelReq, held, late, received, writes>>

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

\* complete / complete_in_transaction.
Complete(s) ==
    /\ held[s] > 0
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
    /\ IF status = "pending"
       THEN status' = "cancelled" /\ cancelReq' = FALSE /\ lockedBy' = None
       ELSE cancelReq' = TRUE /\ UNCHANGED <<status, lockedBy>>
    /\ UNCHANGED <<attempts, leaseLive, held, late, received, writes>>

Release(s) == Complete(s) \/ (\E r \in BOOLEAN : Fail(s, r)) \/ Cancel(s)

\* The store call that records the outcome failed (PostgreSQL down), so the
\* slot drops its attempt without a write: runner/attempt.rs `process_in_span`,
\* `Unsettled::Store`. The row keeps its lease until it expires.
\* trace: not observed (no emission point: the attempt is dropped when the store call that records its outcome fails; the trace spec takes it silently)
Abandon(s) ==
    /\ held[s] # 0
    /\ held' = [held EXCEPT ![s] = 0]
    /\ UNCHANGED <<status, attempts, lockedBy, leaseLive, cancelReq, late, received, writes>>

Next ==
    \/ \E s \in Slots :
        \/ Claim(s) \/ Release(s) \/ Abandon(s)
        \/ StopWaiting(s) \/ LateClaim(s) \/ LateClaimEmpty(s)
    \/ Sweep \/ Expire \/ RequestCancel

\* Weak fairness: some idle slot eventually claims a claimable job, and a slot
\* that holds an attempt eventually finishes it. Expiry and cancellation are
\* not fair; they may never happen.
Fairness ==
    /\ WF_vars(\E s \in Slots : Claim(s) \/ LateClaim(s))
    /\ \A s \in Slots : WF_vars(Release(s))

Spec == Init /\ [][Next]_vars
FairSpec == Spec /\ Fairness

(* Safety *)

\* Every owned write (success, failure, retry, cancel) came from the attempt
\* that holds the lease. This is "succeeded implies completed by the latest
\* attempt", applied to every terminal write.
WriteByLatestAttempt == \A w \in writes : w.attempt = w.latest

\* At most one terminal write per lease (attempt number).
OneTerminalWritePerLease ==
    \A w1, w2 \in writes :
        (w1.attempt = w2.attempt /\ w1.kind # "retry" /\ w2.kind # "retry") => w1 = w2

AttemptsBounded == attempts <= MaxAttempts

\* A cancellation request is never lost: only the end of the job clears it, and
\* no attempt starts after it.
CancelNeverLost ==
    [][/\ (cancelReq /\ ~cancelReq') => status' \in Terminal
       /\ cancelReq => attempts' = attempts]_vars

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

WriteKinds == {"succeeded", "failed", "cancelled", "retry"}

TypeInv ==
    /\ TypeOK
    /\ lockedBy \in {None, "w1", "w2"}
    /\ writes \subseteq [slot : Slots, attempt : 0..MaxAttempts,
                         latest : 0..MaxAttempts, kind : WriteKinds]

\* A terminal write ends the job: no status leaves Terminal, so no slot owns
\* the lease again and no second terminal write can follow.
TerminalWriteEndsJob ==
    \A w \in writes : w.kind # "retry" => status \in Terminal

LateSlotIsIdle == \A s \in Slots : late[s] => held[s] = 0

IndInv ==
    /\ TypeInv
    /\ WriteByLatestAttempt
    /\ OneTerminalWritePerLease
    /\ AttemptsBounded
    /\ EveryAttemptReceived
    /\ LateSlotIsIdle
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

\* Every state of the types above that satisfies IndInv.
IndInit ==
    /\ status \in {"pending", "running"} \cup Terminal
    /\ attempts \in 0..MaxAttempts
    /\ lockedBy \in {None, "w1", "w2"}
    /\ leaseLive \in BOOLEAN
    /\ cancelReq \in BOOLEAN
    /\ held \in [Slots -> 0..MaxAttempts]
    /\ late \in [Slots -> BOOLEAN]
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

=============================================================================
