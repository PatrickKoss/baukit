-------------------------------- MODULE Lease --------------------------------
\* M-18: the lease on one table row that lets one worker at a time do the row's work.
\* Guards: rust/crates/baukit-test/src/protocol.rs
\* Mutant: models/Lease/Lease.tla: `holds[w] = token` -> `TRUE`
\* Mutant: models/Lease/Lease.tla: `IF ~live /\ finishes = 0` -> `IF finishes = 0`
\* Mutant: models/Lease/Lease.tla: `IF ~live /\ finishes = 0` -> `IF ~live`
\* Mutant: models/Lease/Lease.tla: `token' = token + 1` -> `token' = token`
\* Mutant: models/Lease/Lease.tla: `Owns(w) /\ (live \/ Design = "revive")` -> `Owns(w)`
\* Mutant: models/Lease/Lease.tla: `accepted => Owns(w) /\ finishes = 0` -> `accepted => Owns(w)`
\* Synced: b6bb750eddd9922dde592a69b43c63b173b50542
(* Workers claim a row, extend the lease, and give the row back or finish it.
   Each claim gets a new number, the token. A store keeps it as a random ID, an
   attempt counter or a generation. A lease that expires can be taken over, and
   the worker that lost it does not know that yet.
   See README.md for the mapping to a table. *)
EXTENDS Naturals

CONSTANTS
    Workers,    \* processes; two of them may use one worker name in the table
    MaxClaims,  \* bound on won claims
    Design      \* "fixed", "id_only": no write compares the token,
                \* "revive": extend does not look at the deadline

ASSUME Design \in {"fixed", "id_only", "revive"}

VARIABLES
    live,       \* the row has a lease whose deadline has not passed
    token,      \* number of the latest won claim, 0 before the first
    finishes,   \* finishes the store applied
    holds,      \* worker -> number of its last won claim, 0 before the first
    staleWrite  \* the store applied a write of a claim that was not the latest

vars == <<live, token, finishes, holds, staleWrite>>

Init ==
    /\ live = FALSE
    /\ token = 0
    /\ finishes = 0
    /\ holds = [w \in Workers |-> 0]
    /\ staleWrite = FALSE

\* The UPDATE that takes a free row, or finds none.
Claim(w) ==
    /\ token < MaxClaims
    /\ IF ~live /\ finishes = 0
       THEN /\ live' = TRUE
            /\ token' = token + 1
            /\ holds' = [holds EXCEPT ![w] = token']
       ELSE UNCHANGED <<live, token, holds>>
    /\ UNCHANGED <<finishes, staleWrite>>

\* The deadline passes while the worker stalls.
Expire ==
    /\ live
    /\ live' = FALSE
    /\ UNCHANGED <<token, finishes, holds, staleWrite>>

\* The WHERE clause of a write that compares the token.
Owns(w) == Design = "id_only" \/ holds[w] = token

NoteWrite(w, accepted) == staleWrite' = (staleWrite \/ (accepted /\ holds[w] # token))

ExtendWith(w, accepted) ==
    /\ holds[w] # 0
    /\ accepted = (finishes = 0 /\ Owns(w) /\ (live \/ Design = "revive"))
    /\ live' = (live \/ accepted)
    /\ NoteWrite(w, accepted)
    /\ UNCHANGED <<token, finishes, holds>>

Extend(w) == \E accepted \in BOOLEAN : ExtendWith(w, accepted)

\* While nobody took the row over, a store may apply the write of an ended lease or refuse it.
MayAnswer(w, accepted) ==
    /\ holds[w] # 0
    /\ accepted => Owns(w) /\ finishes = 0
    /\ ~accepted => ~(Owns(w) /\ live)

ReleaseWith(w, accepted) ==
    /\ MayAnswer(w, accepted)
    /\ live' = (live /\ ~accepted)
    /\ NoteWrite(w, accepted)
    /\ UNCHANGED <<token, finishes, holds>>

Release(w) == \E accepted \in BOOLEAN : ReleaseWith(w, accepted)

FinishWith(w, accepted) ==
    /\ MayAnswer(w, accepted)
    /\ live' = (live /\ ~accepted)
    /\ finishes' = IF accepted THEN finishes + 1 ELSE finishes
    /\ NoteWrite(w, accepted)
    /\ UNCHANGED <<token, holds>>

Finish(w) == \E accepted \in BOOLEAN : FinishWith(w, accepted)

Next ==
    \/ Expire
    \/ \E w \in Workers : Claim(w) \/ Extend(w) \/ Release(w) \/ Finish(w)

Spec == Init /\ [][Next]_vars /\ WF_vars(\E w \in Workers : Claim(w))

TypeOK ==
    /\ live \in BOOLEAN
    /\ token \in 0..MaxClaims
    /\ finishes \in Nat
    /\ holds \in [Workers -> 0..MaxClaims]
    /\ staleWrite \in BOOLEAN

WriteByLatestClaim == ~staleWrite

OneFinish == finishes <= 1

FinishedRowHasNoLease == finishes > 0 => ~live

OnlyClaimStartsLease == [][~live /\ live' => token' # token]_vars

TakeoverOnlyAfterEnd == [][live /\ live' => token' = token]_vars

FreeRowIsClaimed ==
    (~live /\ finishes = 0 /\ token < MaxClaims) ~> (live \/ finishes > 0)
==============================================================================
