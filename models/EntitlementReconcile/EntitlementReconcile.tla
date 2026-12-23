------------------------ MODULE EntitlementReconcile ------------------------
\* M-12: one subject's cached entitlement, pulls that store what they read, and change events.
\* Guards: rust/crates/baukit-suite/src/platform/cache.rs
\* Guards: rust/crates/baukit-suite/src/platform/postgres.rs
\* Guards: rust/crates/baukit-suite/src/platform/memory.rs
\* Mutant: models/EntitlementReconcile/EntitlementReconcile.tla: `cache.rev < s.rev` -> `cache.rev # s.rev`
\* Mutant: models/EntitlementReconcile/EntitlementReconcile.tla: `unchanged \/ s.tier = cache.tier` -> `TRUE`
\* Mutant: models/EntitlementReconcile/EntitlementReconcile.tla: `(s.tier = "free" \/ cache.tier = "free")` -> `cache.tier = "free"`
\* Mutant: models/EntitlementReconcile/EntitlementReconcile.tla: `cache = None \/ (unchanged /\ cache.tier = "free")` -> `cache = None`
\* Mutant: models/EntitlementReconcile/EntitlementReconcile.tla: `Design # "unfenced" /\ erased` -> `FALSE` with EntitlementReconcile_erasure_fixed
\* Synced: 30662b0e333084e98c725152777a8fd836eace66
(* The hub moves a subject's entitlement revision and sends one event per
   revision, which can arrive late, twice and out of order. It can also have no
   entitlements for the subject for a while. That answer carries no revision.
   Reads look at the row, ask the hub and store the answer, with any delay
   between the three. An event does the same and stores inside its receipt
   transaction. An erasure deletes the row. See README.md for the mapping to baukit-suite. *)
EXTENDS FiniteSets, Integers, Sequences

CONSTANTS
    Requests,   \* concurrent reads, in any process
    Deliveries, \* concurrent receives of a change event
    MaxRev,
    MaxMoves,   \* changes of the hub
    MaxTime,
    TicketLife, \* ticks until the hub's own answer expires
    FreeLife,   \* ticks until an answer "no entitlements" expires
    Erasure,    \* TRUE when the product can erase the subject
    Skew,       \* ticks that a process's clock is behind or ahead at most
    Design      \* "current":  an event deletes the row
                \* "revision": the revision orders every answer
                \* "unfenced": a call stores its answer after an erasure
                \* "fixed":    answers that nobody can order leave a contested row,
                \*             and no call creates a row after an erasure

ASSUME Design \in {"current", "revision", "unfenced", "fixed"}
ASSUME Erasure \in BOOLEAN

Tiers == {"free", "paid"}
None == [rev |-> 0, tier |-> "none", until |-> 0]
Idle == [step |-> "idle", event |-> 0, seen |-> None, got |-> None, at |-> 0]
Separation == 2 * Skew + 1
Processes == Requests \cup Deliveries

VARIABLES
    hub,        \* sequence of tiers; the revision is its length
    active,     \* FALSE while the hub has no entitlements for the subject
    moves,      \* changes of the hub so far
    ended,      \* the tick of the last change to not active
    now,
    cache,      \* the row, None when there is none
    call,       \* process -> its event, the row it saw, the answer it holds, and
                \* the hub's moves at that answer
    applied,    \* event revisions with a receipt
    rowAt,      \* the hub's moves at the answer in the row
    newest,     \* tier -> the most moves of an answer that reached the cache
    erased      \* TRUE after the product erased the subject

vars == <<hub, active, moves, ended, now, cache, call, applied, rowAt, newest, erased>>

Init ==
    /\ hub \in {<<t>> : t \in Tiers}
    /\ active \in BOOLEAN
    /\ moves = 1
    /\ ended = IF active THEN -Separation ELSE 0
    /\ now = 0
    /\ cache = None
    /\ call = [p \in Processes |-> Idle]
    /\ applied = {}
    /\ rowAt = 0
    /\ newest = [t \in Tiers |-> 0]
    /\ erased = FALSE

Live == cache.until > now

Max(a, b) == IF a > b THEN a ELSE b

Clocks == {t \in (now - Skew)..(now + Skew) : t >= 0}

\* What a process with the time `clock` holds after it saw the row `seen` and asked the hub for
\* the event `r`, or 0. Only an answer "no entitlements" takes its life from that clock.
Answer(clock, seen, r) ==
    IF active
    THEN [rev |-> Len(hub), tier |-> hub[Len(hub)], until |-> now + TicketLife]
    ELSE LET expires == clock + FreeLife
         IN [rev |-> Max(r, IF seen.tier = "paid" THEN seen.rev + 1 ELSE seen.rev),
             tier |-> "free",
             until |-> IF seen.tier = "free" /\ seen.until \in expires..(expires + FreeLife)
                       THEN seen.until + 1 ELSE expires]

\* A row that no call in flight has seen.
Contested(rev) ==
    LET taken == {call[p].seen : p \in Processes} \cup {cache}
        until == CHOOSE u \in -(2 * Cardinality(Processes) + 2)..-1 :
            /\ \A s \in taken : s.until # u
            /\ \A v \in (u + 1)..-1 : \E s \in taken : s.until = v
    IN [rev |-> rev, tier |-> "free", until |-> until]

\* The row after the answer `s` of a call that saw `seen`.
Merge(s, seen) ==
    LET unchanged == seen = cache
        newer ==
            \/ cache.rev < s.rev
            \/ cache.rev = s.rev /\ cache.until < s.until
        repeats == seen.tier = "free" /\ s.tier = "free" /\ s.rev = seen.rev
    IN  IF cache = None \/ (unchanged /\ cache.tier = "free") THEN s
        ELSE IF Design = "revision" THEN (IF newer /\ ~repeats THEN s ELSE cache)
        ELSE IF newer /\ (unchanged \/ s.tier = cache.tier) THEN s
        ELSE IF ~unchanged /\ (s.tier = "free" \/ cache.tier = "free")
        THEN Contested(Max(cache.rev, s.rev))
        ELSE cache

Write(p) ==
    LET got == call[p].got
        row == Merge(got, call[p].seen)
        refused == Design # "unfenced" /\ erased /\ cache = None
    IN  IF refused THEN UNCHANGED <<cache, rowAt, newest>>
        ELSE /\ cache' = row
             /\ rowAt' = IF row # got THEN rowAt
                         ELSE IF row = cache THEN Max(rowAt, call[p].at)
                         ELSE call[p].at
             /\ newest' = [newest EXCEPT ![got.tier] = Max(@, call[p].at)]

HubChange(t) ==
    /\ active
    /\ Len(hub) < MaxRev
    /\ moves < MaxMoves
    /\ hub' = Append(hub, t)
    /\ moves' = moves + 1
    /\ UNCHANGED <<active, ended, now, cache, call, applied, rowAt, newest, erased>>

\* The hub stops or starts to have entitlements for the subject.
Toggle ==
    /\ moves < MaxMoves
    /\ active' = ~active
    /\ ended' = IF active THEN now ELSE ended
    /\ moves' = moves + 1
    /\ UNCHANGED <<hub, now, cache, call, applied, rowAt, newest, erased>>

\* The hub does not stop twice within the distance of two clocks: README.md, Limits.
Activity == (active => now >= ended + Separation) /\ Toggle

Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<hub, active, moves, ended, cache, call, applied, rowAt, newest, erased>>

\* The answers that reached the cache before are gone with the row.
Erase ==
    /\ Erasure
    /\ ~erased
    /\ erased' = TRUE
    /\ cache' = None
    /\ rowAt' = 0
    /\ newest' = [t \in Tiers |-> 0]
    /\ UNCHANGED <<hub, active, moves, ended, now, call, applied>>

\* A read that finds a live row answers from it.
CachedRead(q) ==
    /\ call[q] = Idle
    /\ Live
    /\ UNCHANGED vars

Unmoved == UNCHANGED <<hub, active, moves, ended, now, erased>>
Unstored == UNCHANGED <<cache, applied, rowAt, newest>>

\* A call looks at the row. Reads of the account plan do so with a live row too.
\* trace: not observed (Pull and Prepare log both halves of a pull as one line)
Look(p, r) ==
    /\ call[p] = Idle
    /\ call' = [call EXCEPT ![p] = [Idle EXCEPT !.step = "saw", !.event = r, !.seen = cache]]
    /\ Unmoved /\ Unstored

\* Then it gets the hub's answer.
\* trace: not observed (Pull and Prepare log both halves of a pull as one line)
Ask(p, clock) ==
    /\ call[p].step = "saw"
    /\ call' = [call EXCEPT ![p].step = "got", ![p].at = moves,
                            ![p].got = Answer(clock, call[p].seen, call[p].event)]
    /\ Unmoved /\ Unstored

\* Look and Ask with nothing between them.
LookAndAsk(p, r, clock) ==
    /\ call[p] = Idle
    /\ call' = [call EXCEPT ![p] = [step |-> "got", event |-> r, seen |-> cache,
                                    got |-> Answer(clock, cache, r), at |-> moves]]
    /\ Unmoved /\ Unstored

Pull(q, clock) == ~Live /\ LookAndAsk(q, 0, clock)

Store(q) ==
    /\ call[q].step = "got"
    /\ Write(q)
    /\ call' = [call EXCEPT ![q] = Idle]
    /\ UNCHANGED applied
    /\ Unmoved

\* The answer got lost, so the call stores nothing. For an event there is no receipt
\* then, and the hub sends it again.
Abandon(p) ==
    /\ call[p] # Idle
    /\ call' = [call EXCEPT ![p] = Idle]
    /\ Unmoved /\ Unstored

\* Before the receipt transaction. An event that has a receipt is not pulled.
Expects(r) ==
    /\ Design # "current"
    /\ r \in 1..Len(hub)
    /\ r \notin applied

Prepare(d, r, clock) == Expects(r) /\ LookAndAsk(d, r, clock)

\* The receipt transaction. A receive that lost the race for the receipt
\* changes nothing.
Apply(d, r) ==
    /\ r \in 1..Len(hub)
    /\ Design # "current" => call[d].step = "got" /\ r = call[d].event
    /\ applied' = applied \cup {r}
    /\ IF r \in applied THEN UNCHANGED <<cache, rowAt, newest>>
       ELSE IF Design = "current" THEN cache' = None /\ UNCHANGED <<rowAt, newest>>
       ELSE Write(d)
    /\ call' = [call EXCEPT ![d] = Idle]
    /\ Unmoved

\* An event that arrives again after its receipt changes nothing.
Duplicate(r) ==
    /\ r \in applied
    /\ UNCHANGED vars

Next ==
    \/ \E t \in Tiers : HubChange(t)
    \/ Activity
    \/ Tick
    \/ Erase
    \/ \E q \in Requests : CachedRead(q) \/ Look(q, 0) \/ Store(q)
    \/ \E p \in Processes : Abandon(p) \/ \E clock \in Clocks : Ask(p, clock)
    \/ \E d \in Deliveries, r \in 1..MaxRev :
        \/ Expects(r) /\ Look(d, r)
        \/ Apply(d, r)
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

\* A read does not answer "paid" from a row older than a free answer that reached the cache.
NoEndedPlan ==
    Live /\ cache.tier = "paid" => rowAt >= newest["free"]

\* A free row that is older than a paid answer that reached the cache expires with the
\* free life, after which a read asks the hub.
NoHiddenPurchase ==
    Live /\ cache.tier = "free" /\ rowAt < newest["paid"] =>
        cache.until <= now + 2 * FreeLife + Skew

\* A paid answer to a call that saw the present row becomes the row, or finds
\* the same plan there. Otherwise a person who bought a plan stays without it.
PurchaseReachesRow ==
    \A p \in Processes :
        call[p].step = "got" /\ call[p].got.tier = "paid" /\ call[p].seen = cache =>
            LET row == Merge(call[p].got, cache)
            IN  row.tier = "paid" /\ row.rev = call[p].got.rev

NoRowAfterErasure == erased => cache = None

=============================================================================
