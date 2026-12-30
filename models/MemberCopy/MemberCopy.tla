----------------------------- MODULE MemberCopy -----------------------------
\* M-28: a product's copy of the members of one hub organization.
\* Guards: rust/crates/baukit-suite/src/platform/organizations.rs
\* Guards: rust/crates/baukit-suite/src/platform/events.rs
\* Guards: rust/crates/baukit-suite/src/platform/event_writes.rs
\* Mutant: models/MemberCopy/MemberCopy.tla: `{p \in reads[s].todo : reads[s].fresh[p]}` -> `reads[s].todo`
\* Synced: 46bd8e4375ae12ad1d6d514ee32bf7d4eaddc7a5
(* The hub changes members and seats, and sends one event per change. The product
   also reads the hub's pages. Both arrive in any order. The three designs differ
   in what an event is good for: "confirm" asks the hub again, "payload" stores
   what the event says, "revision" compares a number that the hub does not send
   today. See README.md for the mapping to the code. *)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    People,       \* 1..n, person n is on page n
    Slots,        \* reads of the hub that can run at the same time
    MaxChanges,
    MaxLosses,    \* events that the hub gives up on
    MaxErasures,
    Design,
    Missing       \* the part of the design that is left out, or "nothing"

ASSUME Design \in {"confirm", "payload", "revision"}
ASSUME Missing \in {"nothing", "comparison", "start before pages", "one transaction",
                    "mark of a removed person", "mark of a listing", "mark per person", "second read",
                    "second read for others",
                    "own read per event", "fence", "event of an unknown organization",
                    "first listing", "membership of an absent person", "seat of a removed member",
                    "tombstone", "periodic read"}

Has(part) == Missing # part

Lanes == {"seat", "membership"}
NoEvent == [person |-> 0, lane |-> "none", rev |-> 0]
Nothing == [rev |-> 0, listed |-> FALSE]

VARIABLES
    hub,        \* person -> member and seat, as the hub stores them
    rev,        \* number of hub changes so far
    lanes,      \* person -> lane -> events that the product has not answered
    known,      \* the product has listed the organization once
    row,        \* person -> what the product stores
    reads,      \* slot -> one read of the hub, idle when it asks for nobody
    unmarked,   \* people whose row was written without marking the running reads
    erased,     \* people whose account the product erased
    losses,
    lost,       \* person -> hub revision of the newest lost event
    seen,       \* person -> newest hub revision that a stored read saw
    gone,       \* person -> newest hub revision at which the product learned of a removal
    returned    \* people who got access from information older than that

vars == <<hub, rev, lanes, known, row, reads, unmarked, erased, losses, lost, seen, gone, returned>>
ghosts == <<lost, seen, gone, returned>>

Max(a, b) == IF a > b THEN a ELSE b

Idle == [todo |-> {}, event |-> NoEvent, asked |-> {}, answer |-> [p \in People |-> Nothing],
         fresh |-> [p \in People |-> FALSE]]

\* Symmetry for the configs that check no liveness property.
SlotSymmetry == Permutations(Slots)

\* A read that starts now. It is fresh for a person until somebody else writes that person's row.
NewRead(who, event) ==
    [todo |-> who, event |-> event, asked |-> {}, answer |-> [p \in People |-> Nothing],
     fresh |-> [p \in People |-> p \in who]]

Listed(p) == hub[p].member /\ hub[p].seat
Access(p) == row[p].member /\ row[p].seat

\* People can have joined before the product heard of the organization. No event tells of them.
Init ==
    /\ hub \in [People -> {[member |-> FALSE, seat |-> FALSE], [member |-> TRUE, seat |-> TRUE]}]
    /\ rev = 0
    /\ lanes = [p \in People |-> [l \in Lanes |-> <<>>]]
    /\ known = FALSE
    /\ row = [p \in People |-> [member |-> TRUE, seat |-> FALSE, rev |-> 0]]
    /\ reads = [s \in Slots |-> Idle]
    /\ unmarked = {}
    /\ erased = {}
    /\ losses = 0
    /\ lost = [p \in People |-> 0]
    /\ seen = [p \in People |-> 0]
    /\ gone = [p \in People |-> 0]
    /\ returned = {}

(* The hub *)

\* The design "confirm" reads nothing but the arrival of an event.
Event(l, new) ==
    IF Design = "confirm" THEN [rev |-> rev + 1]
    ELSE [rev |-> rev + 1, says |-> IF l = "seat" THEN new.seat ELSE new.member,
          listed |-> new.member /\ new.seat]

\* One transaction changes the member and queues an event for each lane it touched.
Change(p, new, touched) ==
    /\ rev < MaxChanges
    /\ rev' = rev + 1
    /\ hub' = [hub EXCEPT ![p] = new]
    /\ lanes' = [lanes EXCEPT ![p] = [l \in Lanes |->
          IF l \in touched THEN Append(@[l], Event(l, new)) ELSE @[l]]]
    /\ UNCHANGED <<known, row, reads, unmarked, erased, losses, ghosts>>

Join(p) ==
    /\ ~hub[p].member
    /\ Change(p, [member |-> TRUE, seat |-> FALSE], {"membership"})

\* A seat belongs to an active member, so it goes with the membership.
Leave(p) ==
    /\ hub[p].member
    /\ Change(p, [member |-> FALSE, seat |-> FALSE],
              IF hub[p].seat THEN Lanes ELSE {"membership"})

Seat(p) ==
    /\ hub[p].member
    /\ Change(p, [hub[p] EXCEPT !.seat = ~@], {"seat"})

EventOf(p, l) == [person |-> p, lane |-> l, rev |-> Head(lanes[p][l]).rev]
IsHead(e) == e # NoEvent /\ lanes[e.person][e.lane] # <<>> /\ EventOf(e.person, e.lane) = e
Without(e) == [lanes EXCEPT ![e.person][e.lane] = Tail(@)]

\* The hub gives up after its last attempt and goes on with the next event of the lane.
Lose(p, l) ==
    /\ losses < MaxLosses
    /\ lanes[p][l] # <<>>
    /\ losses' = losses + 1
    /\ lost' = [lost EXCEPT ![p] = Max(@, Head(lanes[p][l]).rev)]
    /\ lanes' = Without(EventOf(p, l))
    /\ UNCHANGED <<hub, rev, known, row, reads, unmarked, erased, seen, gone, returned>>

(* The product reads the hub *)

\* The product asks for everybody the first time it hears of an organization.
Scope(p) == IF known \/ ~Has("first listing") THEN {p} ELSE People

Start(s, who, event) ==
    /\ reads[s] = Idle
    /\ reads' = [reads EXCEPT ![s] = NewRead(who, event)]
    /\ UNCHANGED <<hub, rev, lanes, known, row, unmarked, erased, losses, ghosts>>

\* A first attempt can still run when the hub sends the event again.
StartForEvent(s, p, l) ==
    /\ lanes[p][l] # <<>>
    /\ Design = "confirm" \/ ~known
    /\ known \/ Has("event of an unknown organization")
    /\ Start(s, Scope(p), IF Design = "confirm" THEN EventOf(p, l) ELSE NoEvent)

StartListing(s) ==
    /\ rev > 0
    /\ Has("periodic read") \/ ~known
    /\ Start(s, People, NoEvent)

\* After a sign-in the product asks for one person.
StartForPerson(s, p) ==
    /\ known
    /\ Has("periodic read")
    /\ Start(s, {p}, NoEvent)

NextPerson(s) == CHOOSE p \in reads[s].todo \ reads[s].asked :
                \A other \in reads[s].todo \ reads[s].asked : p <= other
First(s) == CHOOSE p \in reads[s].todo : \A other \in reads[s].todo : p <= other

\* Nobody looks at an answer that is too old, so the model forgets it to save states.
ForgetsOldAnswers == Design # "revision" /\ Has("comparison") /\ Has("start before pages")

\* Each page shows the hub at its own moment. Only a page can carry the hub's revision, so
\* somebody who is on no page was absent at the revision of the first page.
Page(s) ==
    /\ reads[s].todo \ reads[s].asked # {}
    /\ LET p == NextPerson(s)
           mark == IF reads[s].asked # {} /\ ~Has("start before pages")
                   THEN [q \in People |-> q \in reads[s].todo] ELSE reads[s].fresh
           at == IF Design = "revision" /\ ~Listed(p) /\ p # First(s)
                 THEN reads[s].answer[First(s)].rev ELSE rev
       IN  reads' = [reads EXCEPT
              ![s].asked = @ \cup {p},
              ![s].answer[p] = IF mark[p] \/ ~ForgetsOldAnswers
                               THEN [rev |-> at, listed |-> Listed(p)] ELSE Nothing,
              ![s].fresh = mark]
    /\ UNCHANGED <<hub, rev, lanes, known, row, unmarked, erased, losses, ghosts>>

\* A read ends without a write: a crash, a timeout or a 503. The hub sends the event again.
Abort(s) ==
    /\ reads[s] # Idle
    /\ reads' = [reads EXCEPT ![s] = Idle]
    /\ UNCHANGED <<hub, rev, lanes, known, row, unmarked, erased, losses, ghosts>>

(* The product writes *)

\* A write of these people makes every running read of them too old.
Marked(rs, who) ==
    [s \in Slots |-> [rs[s] EXCEPT
        !.fresh = [p \in People |-> @[p] /\ p \notin who],
        !.answer = [p \in People |->
            IF p \in who /\ ForgetsOldAnswers THEN Nothing ELSE @[p]]]]

Writable(s) ==
    CASE Design = "revision" -> {p \in reads[s].todo : reads[s].answer[p].rev >= row[p].rev}
      [] ~Has("comparison") -> reads[s].todo
      [] OTHER -> {p \in reads[s].todo : reads[s].fresh[p]}

RowFromHub(p, answer) ==
    IF p \in erased /\ Has("fence") THEN row[p]
    ELSE IF answer.listed THEN [member |-> TRUE, seat |-> TRUE, rev |-> answer.rev]
    ELSE [member |-> row[p].member /\ Has("membership of an absent person"), seat |-> FALSE,
          rev |-> IF Has("tombstone") THEN answer.rev ELSE 0]

\* One transaction with the receipt of the event.
Write(s) ==
    /\ reads[s].todo # {}
    /\ reads[s].asked = reads[s].todo
    /\ reads[s].event = NoEvent \/ IsHead(reads[s].event)
    /\ LET answer == reads[s].answer
           who == Writable(s)
           again == CASE Design = "revision" \/ ~Has("second read") -> {}
                      [] ~Has("second read for others") /\ reads[s].event.person \in who -> {}
                      [] OTHER -> reads[s].todo \ who
           listing == reads[s].todo = People
           marks == IF ~Has("mark per person") THEN IF who = {} THEN {} ELSE People
                    ELSE IF listing THEN IF Has("mark of a listing") THEN who ELSE {}
                    ELSE {p \in who : answer[p].listed \/ Has("mark of a removed person")}
           marked == IF Has("one transaction") THEN Marked(reads, marks) ELSE reads
           next == IF again = {} THEN Idle ELSE NewRead(again, reads[s].event)
       IN  /\ row' = [p \in People |-> IF p \in who THEN RowFromHub(p, answer[p]) ELSE row[p]]
           /\ reads' = [marked EXCEPT ![s] = next]
           /\ unmarked' = IF Has("one transaction") THEN unmarked ELSE unmarked \cup marks
           /\ lanes' = IF again = {} /\ reads[s].event # NoEvent
                       THEN Without(reads[s].event) ELSE lanes
           /\ known' = (known \/ listing \/ ~Has("first listing"))
           /\ seen' = [p \in People |-> IF p \in who /\ MaxLosses > 0
                                        THEN Max(seen[p], answer[p].rev) ELSE seen[p]]
           /\ gone' = [p \in People |-> IF p \in who /\ ~answer[p].listed
                                        THEN Max(gone[p], answer[p].rev) ELSE gone[p]]
           /\ returned' = (returned \ who) \cup
                  {p \in who : answer[p].listed /\ answer[p].rev < gone[p]}
    /\ UNCHANGED <<hub, rev, erased, losses, lost>>

MarkLater ==
    /\ unmarked # {}
    /\ reads' = Marked(reads, unmarked)
    /\ unmarked' = {}
    /\ UNCHANGED <<hub, rev, lanes, known, row, erased, losses, ghosts>>

RowFromEvent(p, l, e) ==
    CASE p \in erased /\ Has("fence") -> row[p]
      [] Design = "revision" ->
            IF e.rev < row[p].rev THEN row[p]
            ELSE [member |-> e.listed, seat |-> e.listed,
                  rev |-> IF e.listed \/ Has("tombstone") THEN e.rev ELSE 0]
      [] l = "seat" -> [row[p] EXCEPT !.seat = e.says]
      [] OTHER -> [row[p] EXCEPT !.member = e.says,
                                 !.seat = @ /\ (e.says \/ Has("seat of a removed member"))]

\* The product stores what the event says, in one transaction with the receipt.
Apply(p, l) ==
    /\ Design # "confirm"
    /\ known
    /\ lanes[p][l] # <<>>
    /\ LET e == Head(lanes[p][l])
           yes == IF Design = "revision" THEN e.listed ELSE e.says
           stored == Design = "payload" \/ e.rev >= row[p].rev
       IN  /\ row' = [row EXCEPT ![p] = RowFromEvent(p, l, e)]
           /\ gone' = IF yes THEN gone ELSE [gone EXCEPT ![p] = Max(@, e.rev)]
           /\ returned' = IF ~yes \/ ~stored THEN returned
                          ELSE IF e.rev < gone[p] THEN returned \cup {p} ELSE returned \ {p}
           /\ lanes' = Without(EventOf(p, l))
    /\ reads' = Marked(reads, {p})
    /\ UNCHANGED <<hub, rev, known, unmarked, erased, losses, lost, seen>>

DropUnknown(p, l) ==
    /\ ~Has("event of an unknown organization")
    /\ ~known
    /\ lanes[p][l] # <<>>
    /\ lanes' = Without(EventOf(p, l))
    /\ UNCHANGED <<hub, rev, known, row, reads, unmarked, erased, losses, ghosts>>

\* An event uses the answer of a read that was already running.
JoinRead(s, p, l) ==
    /\ ~Has("own read per event")
    /\ lanes[p][l] # <<>>
    /\ p \in reads[s].todo
    /\ reads[s].event = NoEvent
    /\ reads' = [reads EXCEPT ![s].event = EventOf(p, l)]
    /\ UNCHANGED <<hub, rev, lanes, known, row, unmarked, erased, losses, ghosts>>

\* The product erases first, so the hub still lists the person for a while.
Erase(p) ==
    /\ Cardinality(erased) < MaxErasures
    /\ p \notin erased
    /\ erased' = erased \cup {p}
    /\ row' = [row EXCEPT ![p] = [member |-> TRUE, seat |-> FALSE, rev |-> 0]]
    /\ reads' = IF Has("fence") THEN reads ELSE Marked(reads, {p})
    /\ UNCHANGED <<hub, rev, lanes, known, unmarked, losses, ghosts>>

Next ==
    \/ \E p \in People : Join(p) \/ Leave(p) \/ Seat(p) \/ Erase(p)
    \/ \E p \in People, l \in Lanes : Lose(p, l) \/ Apply(p, l) \/ DropUnknown(p, l)
    \/ \E s \in Slots :
        \/ StartListing(s)
        \/ Page(s)
        \/ Write(s)
        \/ Abort(s)
        \/ \E p \in People :
            \/ StartForPerson(s, p)
            \/ \E l \in Lanes : StartForEvent(s, p, l) \/ JoinRead(s, p, l)
    \/ MarkLater

Spec == Init /\ [][Next]_vars

\* Another attempt stored the receipt first, so this one writes nothing.
AnsweredElsewhere(s) == reads[s].event # NoEvent /\ ~IsHead(reads[s].event) /\ Abort(s)

(* Reads do not fail forever, and the product lists the organization again and
   again. *)
Fairness ==
    /\ <>[][\A s \in Slots : Abort(s) => AnsweredElsewhere(s)]_vars
    /\ \A s \in Slots : WF_vars(Page(s)) /\ WF_vars(Write(s)) /\ WF_vars(AnsweredElsewhere(s))
    /\ SF_vars(\E s \in Slots : StartListing(s))
    /\ \A p \in People, l \in Lanes :
        SF_vars(Apply(p, l)) /\ SF_vars(\E s \in Slots : StartForEvent(s, p, l))

FairSpec == Spec /\ Fairness

(* Invariants *)

\* After the product learned of a removal, only newer information gives access again.
RemovedStaysOut == \A p \in People : Access(p) => p \notin returned

ErasedStaysOut == \A p \in erased : ~Access(p)

Matches(p) == Access(p) = (Listed(p) /\ p \notin erased)

\* Without an unanswered event the copy equals the hub. After a lost event it needs a read that
\* saw the same change.
Quiet == rev > 0 /\ \A p \in People, l \in Lanes : lanes[p][l] = <<>>
Covered(p) == seen[p] >= lost[p] /\ (losses = 0 \/ known)
Converged == Quiet => \A p \in People : Covered(p) => Matches(p)

Settles == <>[](rev > 0 => \A p \in People : Matches(p))

=============================================================================
