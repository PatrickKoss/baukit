---------------------------- MODULE CreditSpend ----------------------------
\* M-13: one paid piece of work, the attempts that ask for it, and the credit holds in the hub.
\* Guards: rust/crates/baukit-suite/src/platform/credits.rs
\* Mutant: models/CreditSpend/CreditSpend.tla: `(heard /\ after = "settled")` -> `heard`
\* Mutant: models/CreditSpend/CreditSpend.tla: `(heard /\ after = "settled")` -> `heard` with CreditSpend_run_first_fixed
\* Mutant: models/CreditSpend/CreditSpend.tla: `RunFirst /\ ~ran` -> `RunFirst` with CreditSpend_run_first_fixed
\* Synced: 137528825912265d7f7d27b931a7bdbc9a9701d1
(* An attempt holds credits under a key, enqueues the job, and gives the hold
   back when the job was not created. Order says whether the hold on the job
   row is settled before the job runs, or whether the job may run while the
   settle is open. Every answer can get lost, a hold can expire, and the queue
   can deliver the job again. See README.md for the mapping to baukit-suite. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Attempts,   \* requests for the same piece of work
    KeyPer,     \* "attempt": a fresh key per attempt. "work": one key for all
    Order,      \* "settle_first": settle, then run. "run_first": the settle may be open
    RunUnpaid   \* TRUE: the worker runs the job whatever the job row says

ASSUME
    /\ KeyPer \in {"attempt", "work"}
    /\ Order \in {"settle_first", "run_first"}
    /\ RunUnpaid \in BOOLEAN

RunFirst == Order = "run_first"

NoJob == "none"

VARIABLES
    hold,       \* key -> status of the hub's reservation
    phase,      \* attempt -> where its request is
    job,        \* the attempt that created the job
    paid,       \* the worker knows that the hold of the job is settled
    ran,        \* the paid work happened and its result is stored
    unpaidRuns  \* key -> runs that happened while its hold was not settled

vars == <<hold, phase, job, paid, ran, unpaidRuns>>

Keys == IF KeyPer = "attempt" THEN Attempts ELSE {"work"}
KeyOf(a) == IF KeyPer = "attempt" THEN a ELSE "work"

Init ==
    /\ hold = [k \in Keys |-> "none"]
    /\ phase = [a \in Attempts |-> "start"]
    /\ job = NoJob
    /\ paid = FALSE
    /\ ran = FALSE
    /\ unpaidRuns = [k \in Keys |-> 0]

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
    /\ UNCHANGED <<job, paid, ran, unpaidRuns>>

\* One transaction: the job row carries the hold's ID.
CreateJob(a) ==
    /\ phase[a] = "held"
    /\ job = NoJob
    /\ job' = a
    /\ phase' = [phase EXCEPT ![a] = "created"]
    /\ UNCHANGED <<hold, paid, ran, unpaidRuns>>

\* The job exists already, or a quota or an error stopped it.
RejectJob(a) ==
    /\ phase[a] = "held"
    /\ phase' = [phase EXCEPT ![a] = "rejected"]
    /\ UNCHANGED <<hold, job, paid, ran, unpaidRuns>>

\* Releasing a hold that is over changes nothing. An expired one answers like a
\* released one, so the attempt is done with it.
Release(a, heard) ==
    /\ phase[a] = "rejected"
    /\ hold' = [hold EXCEPT ![KeyOf(a)] = IF @ = "pending" THEN "released" ELSE @]
    /\ phase' = IF heard THEN [phase EXCEPT ![a] = "done"] ELSE phase
    /\ UNCHANGED <<job, paid, ran, unpaidRuns>>

\* Settling a settled hold changes nothing, so a repeated settle is safe.
Settle(a, heard) ==
    /\ job = a
    /\ LET after == IF hold[KeyOf(a)] = "pending" THEN "settled" ELSE hold[KeyOf(a)]
       IN  /\ hold' = [hold EXCEPT ![KeyOf(a)] = after]
           /\ paid' = (paid \/ (heard /\ after = "settled"))
    /\ UNCHANGED <<phase, job, ran, unpaidRuns>>

\* With RunFirst, the transaction that stores the result also leaves the settle
\* open on the job row. A delivery that finds a result only settles.
Run ==
    /\ job # NoJob
    /\ paid \/ (RunFirst /\ ~ran) \/ RunUnpaid
    /\ ran' = TRUE
    /\ unpaidRuns' = IF hold[KeyOf(job)] = "settled" THEN unpaidRuns
                     ELSE [unpaidRuns EXCEPT ![KeyOf(job)] = @ + 1]
    /\ UNCHANGED <<hold, phase, job, paid>>

\* The queue delivers the job again, to a worker that knows only the job row.
\* With RunFirst, the row says whether the settle was answered.
Redeliver ==
    /\ job # NoJob
    /\ paid' = (RunFirst /\ paid)
    /\ UNCHANGED <<hold, phase, job, ran, unpaidRuns>>

\* The hold ran out before the worker settled it. The job leaves the queue
\* and the next attempt can create it again.
DropJob ==
    /\ job # NoJob
    /\ hold[KeyOf(job)] = "expired"
    /\ ~ran
    /\ job' = NoJob
    /\ phase' = [phase EXCEPT ![job] = "done"]
    /\ UNCHANGED <<hold, paid, ran, unpaidRuns>>

Expire(k) ==
    /\ hold[k] = "pending"
    /\ hold' = [hold EXCEPT ![k] = "expired"]
    /\ UNCHANGED <<phase, job, paid, ran, unpaidRuns>>

Next ==
    \/ \E a \in Attempts :
        \/ \E heard \in BOOLEAN : Reserve(a, heard) \/ Release(a, heard) \/ Settle(a, heard)
        \/ CreateJob(a)
        \/ RejectJob(a)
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

\* The limit of RunFirst: a hold pays late for one run at most.
OneUnpaidRun == \A k \in Keys : unpaidRuns[k] <= 1

\* A run stays unpaid only while its settle is open or because its hold expired.
FreeOnlyByExpiry ==
    ran => job # NoJob /\ hold[KeyOf(job)] \in {"pending", "settled", "expired"}

\* Does not hold with RunFirst: the hold can expire between the run and the settle.
NoRunLeftUnpaid == ran => job # NoJob /\ hold[KeyOf(job)] # "expired"

\* An attempt is not turned away because an earlier one gave its hold back.
RetryIsServed ==
    \A a \in Attempts : phase[a] = "refused" => hold[KeyOf(a)] # "released"

=============================================================================
