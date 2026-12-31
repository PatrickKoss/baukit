---------------------------- MODULE ArchiveOwner ----------------------------
\* M-24: an archive store serves one database, and a copy of the database deletes nothing in it.
\* Guards: rust/crates/baukit-audit/src/archive_job/ownership.rs
\* Guards: rust/crates/baukit-audit/src/archive_job/postgres_ownership.rs
\* Mutant: models/ArchiveOwner/ArchiveOwner.tla: `IF Block(row[d].number) \in closed` -> `IF FALSE`
\* Mutant: models/ArchiveOwner/ArchiveOwner.tla: `IF fresh[d] = row[d].value THEN "act"` -> `IF TRUE THEN "act"`
\* Mutant: models/ArchiveOwner/ArchiveOwner.tla: `/\ Block(k) \in closed` -> `/\ Closable(d)`
\* Mutant: models/ArchiveOwner/ArchiveOwner.tla: `(Block(row[d].forgotten + 1) + 1) * BlockSize < row[d].number` -> `row[d].forgotten + 1 < row[d].number`
\* Synced: e314662e471dc415ef00ae9b2f42c79b5e422592
(* Two databases that began as one use one store. Each moves the entries of one
   segment into the store or gives the segment up and deletes its object. See
   README.md. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    MaxNumber,  \* the claims that all runs together can make
    BlockSize,  \* the claims of one block
    MaxFaults,  \* crashes, and puts whose answer gets lost
    Waits,      \* a restored database waits before its first claim
    MidRun,     \* the copy can also be taken while a run of the original goes on
    Design      \* "fixed" or the name of one rejected design

ASSUME Design \in {"fixed", "no_claim", "no_marker", "marker_before_put",
    "old_value_counts"}
ASSUME BlockSize \in Nat \ {0}
ASSUME Waits \in BOOLEAN /\ MidRun \in BOOLEAN

Sides == {"original", "copy"}
Numbers == 1..MaxNumber
None == 0

\* A database without a claim belongs to the first block.
Block(n) == (IF n = 0 THEN 0 ELSE n - 1) \div BlockSize

VARIABLES
    row,      \* database -> what is committed there: the claims and the state of the segment
    copied,
    wait,     \* of the copy: until the "run" ends that it was taken in, until the "next" claim, or "over"
    stopped,  \* a person stopped the original for good
    claims,   \* number -> the value of the object, or None
    closed,   \* the blocks that have a marker
    object,   \* the store holds the entries of the segment
    flying,   \* puts whose answer got lost and that can still land
    made,     \* the values made so far, so each is new
    pc, plan, \* database -> the next step of its run, and what it does after the claim
    fresh,    \* database -> the value that this run made
    faults

vars == <<row, copied, wait, stopped, claims, closed, object, flying, made, pc, plan, fresh, faults>>
store == <<claims, closed, object, flying>>
run == <<pc, plan, fresh>>

New == [number |-> 0, value |-> None, next |-> None, forgotten |-> 0, segment |-> "none"]

Init ==
    /\ row = [d \in Sides |-> New]
    /\ copied = FALSE
    /\ wait = "over"
    /\ stopped = FALSE
    /\ claims = [n \in Numbers |-> None]
    /\ closed = {}
    /\ object = FALSE
    /\ flying = {}
    /\ made = 0
    /\ pc = [d \in Sides |-> "idle"]
    /\ plan = [d \in Sides |-> "none"]
    /\ fresh = [d \in Sides |-> None]
    /\ faults = 0

Exists(d) == IF d = "copy" THEN copied ELSE ~stopped
Resting == pc["original"] \in {"idle", "refused"}
Goto(d, step) == pc' = [pc EXCEPT ![d] = step]

\* A backup, a snapshot or a dump, restored at once or later. Only what is committed is in it.
Copy ==
    /\ ~copied
    /\ copied' = TRUE
    /\ MidRun \/ Resting
    /\ wait' = IF ~Waits THEN "over" ELSE IF Resting THEN "next" ELSE "run"
    /\ row' = [row EXCEPT !["copy"] = row["original"]]
    /\ UNCHANGED <<stopped, store, made, run, faults>>

(* The segment. A run writes its object without a claim. *)

BeginSegment ==
    /\ row["original"].segment = "none"
    /\ row' = [row EXCEPT !["original"].segment = "writing"]
    /\ UNCHANGED <<copied, wait, stopped, store, made, run, faults>>

PutObject ==
    /\ row["original"].segment = "writing"
    /\ ~object
    /\ object' = TRUE
    /\ UNCHANGED <<row, copied, wait, stopped, claims, closed, flying, made, run, faults>>

GiveUp(d) ==
    /\ Exists(d)
    /\ pc[d] = "idle"
    /\ row[d].segment = "writing"
    /\ row' = [row EXCEPT ![d].segment = "abandoned"]
    /\ UNCHANGED <<copied, wait, stopped, store, made, run, faults>>

Plans(d) ==
    (IF row[d].segment = "writing" /\ object THEN {"commit"} ELSE {})
    \cup (IF row[d].segment = "abandoned" THEN {"delete"} ELSE {})
    \cup {"nothing"}

(* One claim. *)

\* The run is over long before the wait is.
\* trace: not observed (the end of a run writes nothing. Silent, only before the next Start of the original)
RunEnded ==
    /\ wait = "run"
    /\ Resting
    /\ wait' = "next"
    /\ UNCHANGED <<row, copied, stopped, store, made, run, faults>>

StopForGood ==
    /\ copied
    /\ Resting
    /\ ~stopped
    /\ stopped' = TRUE
    /\ wait' = "over"
    /\ UNCHANGED <<row, copied, store, made, run, faults>>

Start(d) ==
    /\ Exists(d)
    /\ d = "copy" => wait = "over"
    /\ pc[d] = "idle"
    /\ \E what \in Plans(d) : plan' = [plan EXCEPT ![d] = what]
    /\ Goto(d, IF Design = "no_claim" THEN "act" ELSE "propose")
    /\ fresh' = [fresh EXCEPT ![d] = None]
    /\ UNCHANGED <<row, copied, wait, stopped, store, made, faults>>

\* A value that is in the row already belongs to a run that crashed.
Propose(d) ==
    /\ pc[d] = "propose"
    /\ row[d].number < MaxNumber
    /\ IF row[d].next = None
       THEN /\ made' = made + 1
            /\ row' = [row EXCEPT ![d].next = made + 1]
            /\ fresh' = [fresh EXCEPT ![d] = made + 1]
       ELSE UNCHANGED <<made, row, fresh>>
    /\ Goto(d, IF Design = "marker_before_put" THEN "block" ELSE "put")
    /\ UNCHANGED <<copied, wait, stopped, store, plan, faults>>

Filled(n, value) == [claims EXCEPT ![n] = IF @ = None THEN value ELSE @]

Put(d) ==
    LET n == row[d].number + 1 IN
    /\ pc[d] = "put"
    /\ \/ /\ claims' = Filled(n, row[d].next)
          /\ UNCHANGED <<flying, faults>>
       \/ /\ faults < MaxFaults
          /\ faults' = faults + 1
          /\ flying' = flying \cup {<<n, row[d].next>>}
          /\ UNCHANGED claims
    /\ Goto(d, "next")
    /\ UNCHANGED <<row, copied, wait, stopped, closed, object, made, plan, fresh>>

Land(put) ==
    /\ put \in flying
    /\ claims' = Filled(put[1], put[2])
    /\ flying' = flying \ {put}
    /\ UNCHANGED <<row, copied, wait, stopped, closed, object, made, run, faults>>

CheckNext(d) ==
    LET n == row[d].number + 1 IN
    /\ pc[d] = "next"
    /\ Goto(d,
        IF claims[n] = None THEN "idle"
        ELSE IF claims[n] # row[d].next THEN "refused"
        ELSE IF Design = "marker_before_put" THEN "record"
        ELSE "block")
    /\ UNCHANGED <<row, copied, wait, stopped, store, made, plan, fresh, faults>>

\* A late put can fill a name again whose claim is deleted, but it opens no block.
CheckBlock(d) ==
    /\ pc[d] = "block"
    /\ Goto(d,
        IF Block(row[d].number) \in closed /\ Design # "no_marker" THEN "refused"
        ELSE IF Design = "marker_before_put" THEN "put"
        ELSE "record")
    /\ UNCHANGED <<row, copied, wait, stopped, store, made, plan, fresh, faults>>

Record(d) ==
    /\ pc[d] = "record"
    /\ row' = [row EXCEPT ![d].number = @ + 1, ![d].value = row[d].next, ![d].next = None]
    /\ Goto(d, "forget")
    /\ UNCHANGED <<copied, wait, stopped, store, made, plan, fresh, faults>>

\* The whole block of the oldest claim lies before the last claim.
Closable(d) == (Block(row[d].forgotten + 1) + 1) * BlockSize < row[d].number

\* Nothing deletes a marker. A put of one that fails is no step, and the claims stay for now.
Mark(d) ==
    /\ pc[d] = "forget"
    /\ Closable(d)
    /\ closed' = closed \cup {Block(row[d].forgotten + 1)}
    /\ UNCHANGED <<row, copied, wait, stopped, claims, object, flying, made, run, faults>>

\* Deletes the claims of a closed block in order. An object lock keeps them, then nothing changes.
Forget(d) ==
    LET k == row[d].forgotten + 1 IN
    /\ pc[d] = "forget"
    /\ k < row[d].number
    /\ Block(k) \in closed
    /\ claims' = [claims EXCEPT ![k] = None]
    /\ Goto(d, "forgotten")
    /\ UNCHANGED <<row, copied, wait, stopped, closed, object, flying, made, plan, fresh, faults>>

\* A transaction of its own. A run that stops before it, or a copy from before it, deletes the claim again.
Forgotten(d) ==
    /\ pc[d] = "forgotten"
    /\ row' = [row EXCEPT ![d].forgotten = @ + 1]
    /\ Goto(d, "forget")
    /\ UNCHANGED <<copied, wait, stopped, store, made, plan, fresh, faults>>

Claimed(d) ==
    /\ pc[d] = "forget"
    /\ Goto(d,
        IF Design = "old_value_counts" THEN "act"
        ELSE IF fresh[d] = row[d].value THEN "act" ELSE "propose")
    /\ wait' = IF d = "original" /\ wait = "next" THEN "over" ELSE wait
    /\ UNCHANGED <<row, copied, stopped, store, made, plan, fresh, faults>>

(* What the claim protects. *)

Finish(d) ==
    /\ Goto(d, "idle")
    /\ UNCHANGED <<copied, wait, stopped, claims, closed, flying, made, plan, fresh, faults>>

\* The transaction that deletes the rows of the entries.
Commit(d) ==
    /\ pc[d] = "act"
    /\ plan[d] = "commit"
    /\ row' = [row EXCEPT ![d].segment = IF @ = "writing" THEN "stored" ELSE @]
    /\ UNCHANGED object
    /\ Finish(d)

Delete(d) ==
    /\ pc[d] = "act"
    /\ plan[d] = "delete"
    /\ object' = FALSE
    /\ row' = [row EXCEPT ![d].segment = "gone"]
    /\ Finish(d)

\* trace: not observed (the claim at the start of a run protects nothing. Silent, before the next step)
Nothing(d) ==
    /\ pc[d] = "act"
    /\ plan[d] = "nothing"
    /\ UNCHANGED <<row, object>>
    /\ Finish(d)

Crash(d) ==
    /\ pc[d] \notin {"idle", "refused"}
    /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ Goto(d, "idle")
    /\ UNCHANGED <<row, copied, wait, stopped, store, made, plan, fresh>>

\* The next daily run tries again.
\* trace: not observed (the next Start or GiveUp of the database implies it. Silent, only before them)
Retry(d) ==
    /\ pc[d] = "refused"
    /\ Exists(d)
    /\ Goto(d, "idle")
    /\ UNCHANGED <<row, copied, wait, stopped, store, made, plan, fresh, faults>>

Next ==
    \/ Copy
    \/ BeginSegment
    \/ PutObject
    \/ RunEnded
    \/ StopForGood
    \/ \E put \in flying : Land(put)
    \/ \E d \in Sides :
        \/ GiveUp(d)
        \/ Start(d)
        \/ Propose(d)
        \/ Put(d)
        \/ CheckNext(d)
        \/ CheckBlock(d)
        \/ Record(d)
        \/ Mark(d)
        \/ Forget(d)
        \/ Forgotten(d)
        \/ Claimed(d)
        \/ Commit(d)
        \/ Delete(d)
        \/ Nothing(d)
        \/ Crash(d)
        \/ Retry(d)

Spec == Init /\ [][Next]_vars

\* A database that deleted its rows finds the object that holds them. One that was stopped for good does not look.
OnlyCopyStays ==
    \A d \in Sides : (row[d].segment = "stored" /\ ~(d = "original" /\ stopped)) => object

\* No crash and no lost answer stops a database that has no copy.
AloneGoesOn == ~copied => pc["original"] # "refused"

\* One of the two can always go on.
NotBothRefused == pc["copy"] = "refused" => stopped \/ pc["original"] # "refused"
=============================================================================
