------------------------ MODULE EntitlementReconcile ------------------------
\* M-12: one subject's cached entitlement, pulls that store what they read, and change events.
\* Guards: rust/crates/baukit-suite/src/platform/cache.rs
\* Guards: rust/crates/baukit-suite/src/platform/postgres.rs
\* Guards: rust/crates/baukit-suite/src/platform/memory.rs
\* Mutant: models/EntitlementReconcile/EntitlementReconcile.tla: `s.rev > cache.rev` -> `s.rev # cache.rev`
\* Mutant: models/EntitlementReconcile/EntitlementReconcile.tla: `Design # "counted" /\ cache = a.seen` -> `FALSE` with EntitlementReconcile_free_fixed
\* Mutant: models/EntitlementReconcile/EntitlementReconcile.tla: `/\ s.rev = a.seen.rev` -> `/\ FALSE` with EntitlementReconcile_free_fixed
\* Mutant: models/EntitlementReconcile/EntitlementReconcile.tla: `Design # "unfenced" /\ erased` -> `FALSE` with EntitlementReconcile_erasure_fixed
\* Synced: c8142edd7d763f8a5c7b2fda9d6c9cea47b09151
(* The hub moves a subject's entitlement revision and sends one event per
   revision, which can arrive late, twice and out of order. Reads pull the
   current entitlement on a miss and store it some time later. An event pulls
   before its receipt transaction and stores inside it. An account without a
   plan gets a free answer, whose revision the product makes up. An erasure
   deletes the row. See README.md for the
   mapping to baukit-suite. *)
EXTENDS Naturals, Sequences

CONSTANTS
    Requests,   \* concurrent reads, in any process
    Deliveries, \* concurrent receives of a change event
    MaxRev,
    MaxTime,
    Parts,      \* "free": the hub can stop to know entitlements of the subject
                \* "erasure": the product erases the subject
    Design      \* "current":  an event deletes the row
                \* "counted":  every free answer raises the cached revision
                \* "unfenced": a read stores its answer after an erasure
                \* "fixed":    none of these

ASSUME Design \in {"current", "counted", "unfenced", "fixed"}
ASSUME Parts \subseteq {"free", "erasure"}

Tiers == {"free", "paid"}
None == [rev |-> 0, tier |-> "none", until |-> 0]
NoPull == [got |-> None, seen |-> None]
Idle == [event |-> 0, got |-> None, seen |-> None]

VARIABLES
    hub,        \* sequence of tiers; the revision is its length
    now,
    cache,      \* the row, None when there is none
    pull,       \* request -> the entitlement it holds, and the row before it asked
    ready,      \* delivery -> the same, and its event's revision
    applied,    \* event revisions with a receipt
    active,     \* the hub knows entitlements of the subject
    erased      \* the product erased the subject

vars == <<hub, now, cache, pull, ready, applied, active, erased>>

Init ==
    /\ hub \in {<<t>> : t \in Tiers}
    /\ now = 0
    /\ cache = None
    /\ pull = [q \in Requests |-> NoPull]
    /\ ready = [d \in Deliveries |-> Idle]
    /\ applied = {}
    /\ active = TRUE
    /\ erased = FALSE

Live == cache.until > now

Free(s) == s.tier = "free"
Highest(a, b) == IF a > b THEN a ELSE b

\* The revision of a free answer. It outranks a paid row. "counted" also
\* raises the revision of a free row.
FreeRevision ==
    IF cache = None THEN 0
    ELSE IF Free(cache) /\ Design # "counted" THEN cache.rev
    ELSE cache.rev + 1

\* What a pull brings back now, for an event with revision announced or for a
\* read with 0. The answer is valid until the next tick.
Answer(announced) ==
    IF active
    THEN [rev |-> Len(hub), tier |-> hub[Len(hub)], until |-> now + 1]
    ELSE [rev |-> Highest(announced, FreeRevision), tier |-> "free", until |-> now + 1]

\* Two free answers at one instant give equal rows, and an older pull that
\* began at such a row cannot tell them apart. See Limits in README.md.
Distinct(s) ==
    /\ \A q \in Requests : pull[q].seen # s
    /\ \A d \in Deliveries : ready[d].seen # s

\* What the row is after a holds an answer and stores it.
Stored(a) ==
    LET s == a.got
    IN  IF Design # "unfenced" /\ erased /\ cache = None THEN None
        ELSE IF Free(a.seen) /\ Design # "counted" /\ cache = a.seen THEN s
        ELSE IF /\ Free(a.seen) /\ Design # "counted"
                /\ Free(s)
                /\ s.rev = a.seen.rev
             THEN cache
        ELSE IF \/ s.rev > cache.rev
                \/ s.rev = cache.rev /\ s.until > cache.until
        THEN s ELSE cache

\* An answer older than the row before the pull is a failed pull. A free row
\* does not count, because its revision can be made up.
Valid(a) == a.got.rev >= a.seen.rev \/ (Free(a.seen) /\ Design # "counted")

HubChange(t) ==
    /\ Len(hub) < MaxRev
    /\ hub' = Append(hub, t)
    /\ UNCHANGED <<now, cache, pull, ready, applied, active, erased>>

\* The account is closed or opened again. The hub's revision stays.
SetActive(on) ==
    /\ "free" \in Parts
    /\ active # on
    /\ active' = on
    /\ UNCHANGED <<hub, now, cache, pull, ready, applied, erased>>

Erase ==
    /\ "erasure" \in Parts
    /\ ~erased
    /\ erased' = TRUE
    /\ cache' = None
    /\ UNCHANGED <<hub, now, pull, ready, applied, active>>

Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<hub, cache, pull, ready, applied, active, erased>>

\* A read that finds a live row answers from it.
CachedRead(q) ==
    /\ pull[q] = NoPull
    /\ Live
    /\ UNCHANGED vars

\* A read without a live row gets the hub's answer.
Pull(q) ==
    /\ pull[q] = NoPull
    /\ ~Live
    /\ Distinct(Answer(0))
    /\ pull' = [pull EXCEPT ![q] = [got |-> Answer(0), seen |-> cache]]
    /\ UNCHANGED <<hub, now, cache, ready, applied, active, erased>>

Store(q) ==
    /\ pull[q] # NoPull
    /\ Valid(pull[q])
    /\ cache' = Stored(pull[q])
    /\ pull' = [pull EXCEPT ![q] = NoPull]
    /\ UNCHANGED <<hub, now, ready, applied, active, erased>>

\* The answer got lost or is not valid, so the read stores nothing.
Abandon(q) ==
    /\ pull[q] # NoPull
    /\ pull' = [pull EXCEPT ![q] = NoPull]
    /\ UNCHANGED <<hub, now, cache, ready, applied, active, erased>>

\* Before the receipt transaction. An event that has a receipt is not pulled.
Prepare(d, r) ==
    /\ Design # "current"
    /\ r \in 1..Len(hub)
    /\ r \notin applied
    /\ ready[d] = Idle
    /\ Distinct(Answer(r))
    /\ ready' = [ready EXCEPT ![d] = [event |-> r, got |-> Answer(r), seen |-> cache]]
    /\ UNCHANGED <<hub, now, cache, pull, applied, active, erased>>

\* The pull failed, so there is no receipt and the hub sends the event again.
AbandonEvent(d) ==
    /\ ready[d] # Idle
    /\ ready' = [ready EXCEPT ![d] = Idle]
    /\ UNCHANGED <<hub, now, cache, pull, applied, active, erased>>

\* The receipt transaction. A receive that lost the race for the receipt
\* changes nothing.
Apply(d, r) ==
    /\ r \in 1..Len(hub)
    /\ Design # "current" => r = ready[d].event /\ Valid(ready[d])
    /\ applied' = applied \cup {r}
    /\ cache' = IF r \in applied THEN cache
                ELSE IF Design = "current" THEN None
                ELSE Stored(ready[d])
    /\ ready' = [ready EXCEPT ![d] = Idle]
    /\ UNCHANGED <<hub, now, pull, active, erased>>

\* An event that arrives again after its receipt changes nothing.
Duplicate(r) ==
    /\ r \in applied
    /\ UNCHANGED vars

Next ==
    \/ \E t \in Tiers : HubChange(t)
    \/ Tick
    \/ Erase
    \/ \E on \in BOOLEAN : SetActive(on)
    \/ \E q \in Requests : CachedRead(q) \/ Pull(q) \/ Store(q) \/ Abandon(q)
    \/ \E d \in Deliveries :
        \/ AbandonEvent(d)
        \/ \E r \in 1..MaxRev : Prepare(d, r) \/ Apply(d, r)
    \/ \E r \in 1..MaxRev : Duplicate(r)

Spec == Init /\ [][Next]_vars

(* Invariants *)

\* The row is never older than an event the product applied.
RowNotBehindEvent ==
    cache # None => \A r \in applied : cache.rev >= r

\* A read does not answer "paid" from a row older than an applied event that
\* took the tier away.
NoRevokedGrant ==
    Live /\ cache.tier = "paid" =>
        \A r \in applied : r > cache.rev => hub[r] = "paid"

\* While the row is the one a pull began at, a paid answer becomes the row.
\* Otherwise a person who bought a plan stays without it.
PurchaseReachesRow ==
    \A a \in {pull[q] : q \in Requests} \cup {ready[d] : d \in Deliveries} :
        a.got.tier = "paid" /\ cache = a.seen /\ ~erased =>
            Valid(a) /\ Stored(a).rev = a.got.rev /\ Stored(a).tier = "paid"

NoRowAfterErasure == erased => cache = None

=============================================================================
