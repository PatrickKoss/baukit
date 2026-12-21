---------------------------- MODULE CreditSpend ----------------------------
\* M-13: one paid piece of work, the attempts that ask for it, and the credit holds in the hub.
\* Guards: rust/crates/baukit-suite/src/platform/credits.rs
\* Mutant: models/CreditSpend/CreditSpend.tla: `(heard /\ after = "settled")` -> `heard`
\* Synced: 137528825912265d7f7d27b931a7bdbc9a9701d1
(* An attempt holds credits under a key, enqueues the job, and gives the hold
   back when the job was not created. The worker settles the hold on the job
   row before it runs the job. Every answer can get lost, a hold can expire,
   and the queue can deliver the job again. See README.md for the mapping to
   baukit-suite. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Attempts,   \* requests for the same piece of work
    KeyPer,     \* "attempt": a fresh key per attempt. "work": one key for all
    RunUnpaid   \* TRUE: the worker runs the job without a settled hold

ASSUME KeyPer \in {"attempt", "work"} /\ RunUnpaid \in BOOLEAN

NoJob == "none"

VARIABLES
    hold,       \* key -> status of the hub's reservation
    phase,      \* attempt -> where its request is
    job,        \* the attempt that created the job
    paid,       \* the worker knows that the hold of the job is settled
    ran         \* the paid work happened

vars == <<hold, phase, job, paid, ran>>

Keys == IF KeyPer = "attempt" THEN Attempts ELSE {"work"}
KeyOf(a) == IF KeyPer = "attempt" THEN a ELSE "work"

Init ==
    /\ hold = [k \in Keys |-> "none"]
    /\ phase = [a \in Attempts |-> "start"]
    /\ job = NoJob
    /\ paid = FALSE
    /\ ran = FALSE

\* A repeated key gets the first reservation back, whatever became of it.
Held(k) == IF hold[k] = "none" THEN "pending" ELSE hold[k]

\* A lost answer leaves the attempt where it was. It sends the same key again.
Reserve(a, heard) ==
    /\ phase[a] = "start"
    /\ hold' = [hold EXCEPT ![KeyOf(a)] = Held(KeyOf(a))]
    /\ phase' = [phase EXCEPT ![a] =
                    IF ~heard THEN "start"
                    ELSE IF Held(KeyOf(a)) = "pending" THEN "held"
                    ELSE "refused"]
    /\ UNCHANGED <<job, paid, ran>>

\* One transaction: the job row carries the hold's ID.
CreateJob(a) ==
    /\ phase[a] = "held"
    /\ job = NoJob
    /\ job' = a
    /\ phase' = [phase EXCEPT ![a] = "created"]
    /\ UNCHANGED <<hold, paid, ran>>

\* The job exists already, or a quota or an error stopped it.
RejectJob(a) ==
    /\ phase[a] = "held"
    /\ phase' = [phase EXCEPT ![a] = "rejected"]
    /\ UNCHANGED <<hold, job, paid, ran>>

\* Releasing a hold that is over changes nothing. An expired one answers like a
\* released one, so the attempt is done with it.
Release(a, heard) ==
    /\ phase[a] = "rejected"
    /\ hold' = [hold EXCEPT ![KeyOf(a)] = IF @ = "pending" THEN "released" ELSE @]
    /\ phase' = IF heard THEN [phase EXCEPT ![a] = "done"] ELSE phase
    /\ UNCHANGED <<job, paid, ran>>

\* Settling a settled hold changes nothing, so a repeated settle is safe.
Settle(heard) ==
    /\ job # NoJob
    /\ LET after == IF hold[KeyOf(job)] = "pending" THEN "settled" ELSE hold[KeyOf(job)]
       IN  /\ hold' = [hold EXCEPT ![KeyOf(job)] = after]
           /\ paid' = (paid \/ (heard /\ after = "settled"))
    /\ UNCHANGED <<phase, job, ran>>

Run ==
    /\ job # NoJob
    /\ paid \/ RunUnpaid
    /\ ran' = TRUE
    /\ UNCHANGED <<hold, phase, job, paid>>

\* The queue delivers the job again, to a worker that knows nothing.
Redeliver ==
    /\ job # NoJob
    /\ paid' = FALSE
    /\ UNCHANGED <<hold, phase, job, ran>>

\* The hold ran out before the worker settled it. The job leaves the queue
\* and the next attempt can create it again.
DropJob ==
    /\ job # NoJob
    /\ hold[KeyOf(job)] = "expired"
    /\ ~ran
    /\ job' = NoJob
    /\ phase' = [phase EXCEPT ![job] = "done"]
    /\ UNCHANGED <<hold, paid, ran>>

Expire(k) ==
    /\ hold[k] = "pending"
    /\ hold' = [hold EXCEPT ![k] = "expired"]
    /\ UNCHANGED <<phase, job, paid, ran>>

Next ==
    \/ \E a \in Attempts :
        \/ \E heard \in BOOLEAN : Reserve(a, heard) \/ Release(a, heard)
        \/ CreateJob(a)
        \/ RejectJob(a)
    \/ \E heard \in BOOLEAN : Settle(heard)
    \/ Run
    \/ Redeliver
    \/ DropJob
    \/ \E k \in Keys : Expire(k)

Spec == Init /\ [][Next]_vars

(* Invariants *)

ChargedOnce == Cardinality({k \in Keys : hold[k] = "settled"}) <= 1

\* Only the hold of the job that exists is charged.
ChargedForWork ==
    \A k \in Keys : hold[k] = "settled" => job # NoJob /\ KeyOf(job) = k

\* Work that ran is paid.
NoFreeRun == ran => job # NoJob /\ hold[KeyOf(job)] = "settled"

\* An attempt is not turned away because an earlier one gave its hold back.
RetryIsServed ==
    \A a \in Attempts : phase[a] = "refused" => hold[KeyOf(a)] # "released"

=============================================================================
