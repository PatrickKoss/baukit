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
\* Mutant: models/EntitlementReconcile/EntitlementReconcile.tla: `!.fresh = FALSE` -> `!.fresh = @`
\* Synced: 70308ce4864589019241251bab65cfed770fdfa4
(* The hub moves a subject's entitlement revision and sends one event per
   revision, which can arrive late, twice and out of order. It can also have no
   entitlements for the subject for a while. That answer carries no revision.
   Reads look at the row, ask the hub and store the answer, with any delay
   between the three. An event does the same and stores inside its receipt
   transaction. An erasure deletes the row. See README.md for the mapping to baukit-suite. *)
EXTENDS Integers, Sequences, TLC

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
                \* "content":  a call takes a row that looks like the one it saw for that row
                \* "fixed":    answers that nobody can order leave a contested row,
                \*             and no call creates a row after an erasure

ASSUME Design \in {"current", "revision", "unfenced", "content", "fixed"}
ASSUME Erasure \in BOOLEAN

Tiers == {"free", "paid"}
None == [rev |-> 0, tier |-> "none", until |-> 0]
Idle == [step |-> "idle", event |-> 0, seen |-> None, fresh |-> FALSE,
         got |-> None, at |-> 0]
Processes == Requests \cup Deliveries

VARIABLES
    hub,        \* sequence of tiers; the revision is its length
    active,     \* FALSE while the hub has no entitlements for the subject
    moves,      \* changes of the hub so far
    now,
    cache,      \* the row, None when there is none
    call,       \* process -> its event, the row it saw, whether nobody wrote that row since,
                \* the answer it holds, and the hub's moves at that answer
    applied,    \* event revisions with a receipt
    rowAt,      \* the hub's moves at the answer in the row
    newest,     \* tier -> the most moves of an answer that reached the cache
    erased      \* TRUE after the product erased the subject

vars == <<hub, active, moves, now, cache, call, applied, rowAt, newest, erased>>

Init ==
    /\ hub \in {<<t>> : t \in Tiers}
    /\ active \in BOOLEAN
    /\ moves = 1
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
    ELSE [rev |-> Max(r, IF seen.tier = "paid" THEN seen.rev + 1 ELSE seen.rev),
          tier |-> "free", until |-> clock + FreeLife]

\* A row that is expired for every clock.
Contested(rev) == [rev |-> rev, tier |-> "free", until |-> -1]

\* What a call still needs of the row it saw, before and after the hub's answer. The rest would only
\* add states.
Seen(row) == IF Design = "content" THEN row ELSE [row EXCEPT !.until = 0]
SeenAfter(row) == IF Design \in {"content", "revision"} THEN Seen(row) ELSE None

Unchanged(p) == IF Design = "content" THEN call[p].seen = cache ELSE call[p].fresh

\* What the answer `s` of a call that saw `seen` writes. None leaves the row as it is.
Merge(s, seen, unchanged) ==
    LET newer ==
            \/ cache.rev < s.rev
            \/ cache.rev = s.rev /\ cache.until < s.until
        repeats == seen.tier = "free" /\ s.tier = "free" /\ s.rev = seen.rev
    IN  IF cache = None \/ (unchanged /\ cache.tier = "free") THEN s
        ELSE IF Design = "revision" THEN (IF newer /\ ~repeats THEN s ELSE None)
        ELSE IF newer /\ (unchanged \/ s.tier = cache.tier) THEN s
        ELSE IF ~unchanged /\ (s.tier = "free" \/ cache.tier = "free")
        THEN Contested(Max(cache.rev, s.rev))
        ELSE None

\* The calls after the row was written or deleted.
Overtaken ==
    [p \in Processes |-> IF call[p] = Idle THEN Idle ELSE [call[p] EXCEPT !.fresh = FALSE]]

Done(p) == [call EXCEPT ![p] = Idle]

\* Ends the call of `p` with its answer in the cache.
Write(p) ==
    LET got == call[p].got
        merged == Merge(got, call[p].seen, Unchanged(p))
        row == IF merged = None THEN cache ELSE merged
        refused == Design # "unfenced" /\ erased /\ cache = None
    IN  IF refused THEN call' = Done(p) /\ UNCHANGED <<cache, rowAt, newest>>
        ELSE /\ cache' = row
             /\ call' = IF merged = None THEN Done(p) ELSE [Overtaken EXCEPT ![p] = Idle]
             /\ rowAt' = IF row # got THEN rowAt
                         ELSE IF row = cache THEN Max(rowAt, call[p].at)
                         ELSE call[p].at
             /\ newest' = [newest EXCEPT ![got.tier] = Max(@, call[p].at)]

HubChange(t) ==
    /\ Len(hub) < MaxRev
    /\ moves < MaxMoves
    /\ hub' = Append(hub, t)
    /\ moves' = moves + 1
    /\ UNCHANGED <<active, now, cache, call, applied, rowAt, newest, erased>>

\* The hub stops or starts to have entitlements for the subject.
Activity ==
    /\ moves < MaxMoves
    /\ active' = ~active
    /\ moves' = moves + 1
    /\ UNCHANGED <<hub, now, cache, call, applied, rowAt, newest, erased>>

Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<hub, active, moves, cache, call, applied, rowAt, newest, erased>>

\* The answers that reached the cache before are gone with the row.
Erase ==
    /\ Erasure
    /\ ~erased
    /\ erased' = TRUE
    /\ cache' = None
    /\ rowAt' = 0
    /\ newest' = [t \in Tiers |-> 0]
    /\ call' = Overtaken
    /\ UNCHANGED <<hub, active, moves, now, applied>>

\* A read that finds a live row answers from it.
CachedRead(q) ==
    /\ call[q] = Idle
    /\ Live
    /\ UNCHANGED vars

Unmoved == UNCHANGED <<hub, active, moves, now, erased>>
Unstored == UNCHANGED <<cache, applied, rowAt, newest>>

\* A call looks at the row. Reads of the account plan do so with a live row too.
\* trace: not observed (Pull and Prepare log both halves of a pull as one line)
Look(p, r) ==
    /\ call[p] = Idle
    /\ call' = [call EXCEPT ![p] = [Idle EXCEPT !.step = "saw", !.event = r,
                                             !.seen = Seen(cache), !.fresh = TRUE]]
    /\ Unmoved /\ Unstored

\* Then it gets the hub's answer.
\* trace: not observed (Pull and Prepare log both halves of a pull as one line)
Ask(p, clock) ==
    /\ call[p].step = "saw"
    /\ call' = [call EXCEPT ![p].step = "got", ![p].at = moves,
                            ![p].seen = SeenAfter(@),
                            ![p].got = Answer(clock, call[p].seen, call[p].event)]
    /\ Unmoved /\ Unstored

\* Look and Ask with nothing between them.
LookAndAsk(p, r, clock) ==
    /\ call[p] = Idle
    /\ call' = [call EXCEPT ![p] = [step |-> "got", event |-> r, seen |-> SeenAfter(cache),
                                    fresh |-> TRUE, got |-> Answer(clock, cache, r), at |-> moves]]
    /\ Unmoved /\ Unstored

Pull(q, clock) == ~Live /\ LookAndAsk(q, 0, clock)

Store(q) ==
    /\ call[q].step = "got"
    /\ Write(q)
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
    /\ IF r \in applied THEN call' = Done(d) /\ UNCHANGED <<cache, rowAt, newest>>
       ELSE IF Design = "current"
       THEN cache' = None /\ call' = [Overtaken EXCEPT ![d] = Idle] /\ UNCHANGED <<rowAt, newest>>
       ELSE Write(d)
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

\* SYMMETRY of the large configurations: reads differ in nothing but their
\* name, and so do receivers.
SameKind == Permutations(Requests) \cup Permutations(Deliveries)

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
        cache.until <= now + Skew + FreeLife

\* A paid answer to a call that saw the present row becomes the row, or finds
\* the same plan there. Otherwise a person who bought a plan stays without it.
PurchaseReachesRow ==
    \A p \in Processes :
        call[p].step = "got" /\ call[p].got.tier = "paid" /\ call[p].fresh =>
            LET merged == Merge(call[p].got, call[p].seen, TRUE)
                row == IF merged = None THEN cache ELSE merged
            IN  row.tier = "paid" /\ row.rev = call[p].got.rev

NoRowAfterErasure == erased => cache = None

=============================================================================
