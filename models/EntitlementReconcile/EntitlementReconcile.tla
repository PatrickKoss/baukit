------------------------ MODULE EntitlementReconcile ------------------------
\* M-12: one subject's cached entitlement, pulls that store what they read, and change events.
\* Guards: rust/crates/baukit-suite/src/platform/cache.rs
\* Guards: rust/crates/baukit-suite/src/platform/postgres.rs
\* Guards: rust/crates/baukit-suite/src/platform/memory.rs
\* Mutant: models/EntitlementReconcile/EntitlementReconcile.tla: `s.rev > cache.rev` -> `s.rev # cache.rev`
\* Omits: rust/crates/baukit-suite/src/platform/postgres.rs::with_erasure_fence (the model has no erasure)
\* Synced: c8142edd7d763f8a5c7b2fda9d6c9cea47b09151
(* The hub moves a subject's entitlement revision and sends one event per
   revision, which can arrive late, twice and out of order. Reads pull the
   current entitlement on a miss and store it some time later. An event pulls
   before its receipt transaction and stores inside it. See README.md for the
   mapping to baukit-suite. *)
EXTENDS Naturals, Sequences

CONSTANTS
    Requests,   \* concurrent reads, in any process
    Deliveries, \* concurrent receives of a change event
    MaxRev,
    MaxTime,
    Design      \* "current": an event deletes the row
                \* "fixed":   an event stores the entitlement it pulled

ASSUME Design \in {"current", "fixed"}

Tiers == {"free", "paid"}
None == [rev |-> 0, tier |-> "none", until |-> 0]
Idle == [event |-> 0, got |-> None]

VARIABLES
    hub,        \* sequence of tiers; the revision is its length
    now,
    cache,      \* the row, None when there is none
    pull,       \* request -> entitlement it holds and has not stored yet
    ready,      \* delivery -> its event's revision and the entitlement it pulled
    applied     \* event revisions with a receipt

vars == <<hub, now, cache, pull, ready, applied>>

Init ==
    /\ hub \in {<<t>> : t \in Tiers}
    /\ now = 0
    /\ cache = None
    /\ pull = [q \in Requests |-> None]
    /\ ready = [d \in Deliveries |-> Idle]
    /\ applied = {}

Live == cache.until > now

\* What the hub answers now. The answer is valid until the next tick.
Answer == [rev |-> Len(hub), tier |-> hub[Len(hub)], until |-> now + 1]

\* The upsert: a newer revision, or the same revision that lives longer.
Upsert(s) ==
    IF \/ s.rev > cache.rev
       \/ s.rev = cache.rev /\ s.until > cache.until
    THEN s ELSE cache

HubChange(t) ==
    /\ Len(hub) < MaxRev
    /\ hub' = Append(hub, t)
    /\ UNCHANGED <<now, cache, pull, ready, applied>>

Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<hub, cache, pull, ready, applied>>

\* A read that finds a live row answers from it.
CachedRead(q) ==
    /\ pull[q] = None
    /\ Live
    /\ UNCHANGED vars

\* A read without a live row gets the hub's answer.
Pull(q) ==
    /\ pull[q] = None
    /\ ~Live
    /\ pull' = [pull EXCEPT ![q] = Answer]
    /\ UNCHANGED <<hub, now, cache, ready, applied>>

Store(q) ==
    /\ pull[q] # None
    /\ cache' = Upsert(pull[q])
    /\ pull' = [pull EXCEPT ![q] = None]
    /\ UNCHANGED <<hub, now, ready, applied>>

\* The answer got lost, so the read stores nothing.
Abandon(q) ==
    /\ pull[q] # None
    /\ pull' = [pull EXCEPT ![q] = None]
    /\ UNCHANGED <<hub, now, cache, ready, applied>>

\* Before the receipt transaction. An event that has a receipt is not pulled.
Prepare(d, r) ==
    /\ Design = "fixed"
    /\ r \in 1..Len(hub)
    /\ r \notin applied
    /\ ready[d] = Idle
    /\ ready' = [ready EXCEPT ![d] = [event |-> r, got |-> Answer]]
    /\ UNCHANGED <<hub, now, cache, pull, applied>>

\* The pull failed, so there is no receipt and the hub sends the event again.
AbandonEvent(d) ==
    /\ ready[d] # Idle
    /\ ready' = [ready EXCEPT ![d] = Idle]
    /\ UNCHANGED <<hub, now, cache, pull, applied>>

\* The receipt transaction. A receive that lost the race for the receipt
\* changes nothing.
Apply(d, r) ==
    /\ r \in 1..Len(hub)
    /\ Design = "fixed" => r = ready[d].event
    /\ applied' = applied \cup {r}
    /\ cache' = IF r \in applied THEN cache
                ELSE IF Design = "current" THEN None
                ELSE Upsert(ready[d].got)
    /\ ready' = [ready EXCEPT ![d] = Idle]
    /\ UNCHANGED <<hub, now, pull>>

\* An event that arrives again after its receipt changes nothing.
Duplicate(r) ==
    /\ r \in applied
    /\ UNCHANGED vars

Next ==
    \/ \E t \in Tiers : HubChange(t)
    \/ Tick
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

=============================================================================
