----------------------------- MODULE MemberCopy -----------------------------
\* M-28: a product's copy of the members of one hub organization.
\* Guards: rust/crates/baukit-suite/src/platform/member_copy/changes.rs
\* Guards: rust/crates/baukit-suite/src/platform/member_copy/handler.rs
\* Guards: rust/crates/baukit-suite/src/platform/member_copy/jobs.rs
\* Guards: rust/crates/baukit-suite/src/platform/member_copy/postgres.rs
\* Guards: rust/crates/baukit-suite/src/platform/member_copy/read.rs
\* Guards: rust/crates/baukit-suite/src/platform/event_writes.rs
\* Mutant: models/MemberCopy/MemberCopy.tla: `{p \in reads[s].todo : reads[s].fresh[p]}` -> `reads[s].todo`
\* Synced: 46bd8e4375ae12ad1d6d514ee32bf7d4eaddc7a5
(* The hub changes members and seats, and sends one event per change. The product
   also reads the hub's pages. Both arrive in any order. The three designs differ
   in what an event is good for: "request" stores that somebody has to be read
   again, "payload" stores what the event says, "revision" compares a number that
   the hub does not send today. See README.md for the mapping to the code. *)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    People,       \* 1..n, person n is on page n
    Slots,        \* reads of the hub that can run at the same time
    MaxChanges,
    MaxLosses,    \* events that the hub gives up on
    MaxErasures,
    MaxSwitches,  \* times the hub turns the product on or off for the organization
    OnlyAccounts, \* the product stores nobody without a local account
    Design,
    Missing       \* the part of the design that is left out, or "nothing"

ASSUME Design \in {"request", "payload", "revision"}
ASSUME Missing \in {"nothing", "comparison", "start before pages", "one transaction",
                    "mark of a removed person", "mark of a listing",
                    "younger request", "skipped request", "request for a skipped person",
                    "fence", "event of an unknown organization", "first listing",
                    "read after a sign-in", "membership of an absent person",
                    "seat of a removed member", "tombstone", "periodic read"}

Has(part) == Missing # part

Lanes == {"seat", "membership"}
Nothing == [rev |-> 0, listed |-> FALSE]
Everybody == 0  \* the request that names no person

VARIABLES
    hub,        \* person -> member and seat, as the hub stores them
    rev,        \* number of hub changes so far
    on,         \* the organization uses the product
    switches,   \* events about the organization that the product has not answered
    turned,     \* number of switches so far
    lanes,      \* person -> lane -> events that the product has not answered
    wanted,     \* people whom the product still has to read, stored with the receipt
    account,    \* people with a local account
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

ghosts == <<lost, seen, gone, returned>>
org == <<on, switches, turned>>
vars == <<hub, rev, org, lanes, wanted, account, known, row, reads, unmarked, erased, losses, ghosts>>

Max(a, b) == IF a > b THEN a ELSE b

Idle == [todo |-> {}, asked |-> {}, answer |-> [p \in People |-> Nothing],
         fresh |-> [p \in People |-> FALSE], serves |-> {}]

\* Symmetry for the configs that check no liveness property.
SlotSymmetry == Permutations(Slots)

\* A read that starts now. It is fresh for a person until somebody else writes that person's row.
\* It serves the requests that are stored by now.
NewRead(who) ==
    [todo |-> who, asked |-> {}, answer |-> [p \in People |-> Nothing],
     fresh |-> [p \in People |-> p \in who],
     serves |-> wanted \cap (IF who = People THEN who \cup {Everybody} ELSE who)]

Listed(p) == on /\ hub[p].member /\ hub[p].seat
Access(p) == row[p].member /\ row[p].seat

\* People can have joined before the product heard of the organization. No event tells of them.
Init ==
    /\ hub \in [People -> {[member |-> FALSE, seat |-> FALSE], [member |-> TRUE, seat |-> TRUE]}]
    /\ rev = 0
    /\ on = TRUE
    /\ switches = 0
    /\ turned = 0
    /\ lanes = [p \in People |-> [l \in Lanes |-> <<>>]]
    /\ wanted = {}
    /\ account = IF OnlyAccounts THEN {} ELSE People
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

\* The design "request" reads nothing but the arrival of an event.
Event(l, new) ==
    IF Design = "request" THEN [rev |-> rev + 1]
    ELSE [rev |-> rev + 1, says |-> IF l = "seat" THEN new.seat ELSE new.member,
          listed |-> new.member /\ new.seat]

\* One transaction changes the member and queues an event for each lane it touched.
Change(p, new, touched) ==
    /\ rev < MaxChanges
    /\ rev' = rev + 1
    /\ hub' = [hub EXCEPT ![p] = new]
    /\ lanes' = [lanes EXCEPT ![p] = [l \in Lanes |->
          IF l \in touched THEN Append(@[l], Event(l, new)) ELSE @[l]]]
    /\ UNCHANGED <<org, wanted, account, known, row, reads, unmarked, erased, losses, ghosts>>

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

\* Turning the product on or off changes what everybody may do, and sends one event.
Switch ==
    /\ turned < MaxSwitches
    /\ turned' = turned + 1
    /\ on' = ~on
    /\ switches' = switches + 1
    /\ UNCHANGED <<hub, rev, lanes, wanted, account, known, row, reads, unmarked, erased, losses, ghosts>>

Without(p, l) == [lanes EXCEPT ![p][l] = Tail(@)]

\* The hub gives up after its last attempt and goes on with the next event of the lane.
Lose(p, l) ==
    /\ losses < MaxLosses
    /\ lanes[p][l] # <<>>
    /\ losses' = losses + 1
    /\ lost' = [lost EXCEPT ![p] = Max(@, Head(lanes[p][l]).rev)]
    /\ lanes' = Without(p, l)
    /\ UNCHANGED <<hub, rev, org, wanted, account, known, row, reads, unmarked, erased, seen, gone,
                   returned>>

(* The product reads the hub *)

Start(s, who) ==
    /\ reads[s] = Idle
    /\ reads' = [reads EXCEPT ![s] = NewRead(who)]
    /\ UNCHANGED <<hub, rev, org, lanes, wanted, account, known, row, unmarked, erased, losses, ghosts>>

\* The first read of an organization asks for everybody, and so does the periodic one.
StartListing(s) ==
    /\ rev > 0 \/ turned > 0
    /\ Has("periodic read") \/ ~known \/ Everybody \in wanted
    /\ Start(s, People)

StartForPerson(s, p) ==
    /\ Has("periodic read") \/ p \in wanted
    /\ Start(s, {p})

NextPerson(s) == CHOOSE p \in reads[s].todo \ reads[s].asked :
                \A other \in reads[s].todo \ reads[s].asked : p <= other
First(s) == CHOOSE p \in reads[s].todo : \A other \in reads[s].todo : p <= other

\* No row comes from an answer that is too old, so the model forgets it to save states.
ForgetsOldAnswers == Design # "revision" /\ Has("comparison") /\ Has("start before pages")

\* A listing that serves the request for everybody still has to know whom it skipped.
OldAnswer(read, listed) == [rev |-> 0, listed |-> listed /\ Everybody \in read.serves]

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
                               THEN [rev |-> at, listed |-> Listed(p)]
                               ELSE OldAnswer(reads[s], Listed(p)),
              ![s].fresh = mark]
    /\ UNCHANGED <<hub, rev, org, lanes, wanted, account, known, row, unmarked, erased, losses, ghosts>>

\* A read ends without a write: a crash, a timeout or a refusal. Its requests stay.
Abort(s) ==
    /\ reads[s] # Idle
    /\ reads' = [reads EXCEPT ![s] = Idle]
    /\ UNCHANGED <<hub, rev, org, lanes, wanted, account, known, row, unmarked, erased, losses, ghosts>>

(* The product writes *)

\* A write of these people makes every running read of them too old.
Marked(rs, who) ==
    [s \in Slots |-> [rs[s] EXCEPT
        !.fresh = [p \in People |-> @[p] /\ p \notin who],
        !.answer = [p \in People |->
            IF p \in who /\ ForgetsOldAnswers THEN OldAnswer(rs[s], @[p].listed) ELSE @[p]]]]

Writable(s) ==
    CASE Design = "revision" -> {p \in reads[s].todo : reads[s].answer[p].rev >= row[p].rev}
      [] ~Has("comparison") -> reads[s].todo
      [] OTHER -> {p \in reads[s].todo : reads[s].fresh[p]}

\* Whom the product may store.
Allowed(p) == p \in account /\ (p \notin erased \/ ~Has("fence"))

RowFromHub(p, answer) ==
    IF ~Allowed(p) THEN row[p]
    ELSE IF answer.listed THEN [member |-> TRUE, seat |-> TRUE, rev |-> answer.rev]
    ELSE [member |-> row[p].member /\ Has("membership of an absent person"), seat |-> FALSE,
          rev |-> IF Has("tombstone") THEN answer.rev ELSE 0]

\* A request that is stored now is younger than every running read.
Asked(rs, who) == [s \in Slots |-> [rs[s] EXCEPT
                      !.serves = IF Has("younger request") THEN @ \ who ELSE @ \cup who]]

\* One transaction writes the rows and deletes the requests that the read served. Whoever a listing
\* skips gets a request of their own when the listing answered the request for everybody. Somebody
\* who has no row and is not listed needs none, because both answers say the same.
Write(s) ==
    /\ reads[s].todo # {}
    /\ reads[s].asked = reads[s].todo
    /\ LET answer == reads[s].answer
           who == Writable(s)
           listing == reads[s].todo = People
           marks == IF who = {} THEN {}
                    ELSE IF listing THEN IF Has("mark of a listing") THEN People ELSE {}
                    ELSE {p \in who : /\ Allowed(p)
                                      /\ answer[p].listed \/ Has("mark of a removed person")}
           marked == IF Has("one transaction") THEN Marked(reads, marks) ELSE reads
           served == reads[s].serves \cap
                     (IF Has("skipped request") THEN who \cup {Everybody}
                      ELSE reads[s].todo \cup {Everybody})
           again == IF Everybody \in served /\ Has("request for a skipped person")
                    THEN {p \in reads[s].todo \ who :
                              Allowed(p) /\ (answer[p].listed \/ Access(p) \/ p \in wanted)}
                    ELSE {}
       IN  /\ row' = [p \in People |-> IF p \in who THEN RowFromHub(p, answer[p]) ELSE row[p]]
           /\ reads' = Asked([marked EXCEPT ![s] = Idle], again)
           /\ unmarked' = IF Has("one transaction") THEN unmarked ELSE unmarked \cup marks
           /\ wanted' = (wanted \ served) \cup again
           /\ known' = (known \/ listing \/ ~Has("first listing"))
           /\ seen' = [p \in People |-> IF p \in who /\ MaxLosses > 0
                                        THEN Max(seen[p], answer[p].rev) ELSE seen[p]]
           /\ gone' = [p \in People |-> IF p \in who /\ ~answer[p].listed /\ (listing \/ Allowed(p))
                                        THEN Max(gone[p], answer[p].rev) ELSE gone[p]]
           /\ returned' = (returned \ who) \cup
                  {p \in who : answer[p].listed /\ answer[p].rev < gone[p]}
    /\ UNCHANGED <<hub, rev, org, lanes, account, erased, losses, lost>>

\* trace: not observed (the code marks in the transaction that writes)
MarkLater ==
    /\ unmarked # {}
    /\ reads' = Marked(reads, unmarked)
    /\ unmarked' = {}
    /\ UNCHANGED <<hub, rev, org, lanes, wanted, account, known, row, erased, losses, ghosts>>

\* The product stores with the receipt that it has to read this person, and everybody when it
\* does not know the organization. The read comes later.
Request(p, l) ==
    /\ Design = "request"
    /\ lanes[p][l] # <<>>
    /\ LET who == IF ~known /\ ~Has("event of an unknown organization") THEN {}
                  ELSE (IF Allowed(p) THEN {p} ELSE {})
                       \cup (IF known \/ ~Has("first listing") THEN {} ELSE {Everybody})
       IN  /\ wanted' = wanted \cup who
           /\ reads' = Asked(reads, who)
    /\ lanes' = Without(p, l)
    /\ UNCHANGED <<hub, rev, org, account, known, row, unmarked, erased, losses, ghosts>>

RequestEverybody ==
    /\ Design = "request"
    /\ switches > 0
    /\ switches' = switches - 1
    /\ wanted' = wanted \cup {Everybody}
    /\ reads' = Asked(reads, {Everybody})
    /\ UNCHANGED <<hub, rev, on, turned, lanes, account, known, row, unmarked, erased, losses, ghosts>>

\* The product reads a person after it created the account. It tries until the read counts.
\* trace: not observed (the traced product also stores people without an account)
SignIn(p) ==
    /\ p \notin account \cup erased
    /\ account' = account \cup {p}
    /\ wanted' = IF Has("read after a sign-in") THEN wanted \cup {p} ELSE wanted
    /\ reads' = Asked(reads, {p})
    /\ UNCHANGED <<hub, rev, org, lanes, known, row, unmarked, erased, losses, ghosts>>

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
\* trace: not observed (the code has the design "request")
Apply(p, l) ==
    /\ Design # "request"
    /\ known
    /\ lanes[p][l] # <<>>
    /\ LET e == Head(lanes[p][l])
           yes == IF Design = "revision" THEN e.listed ELSE e.says
           stored == Design = "payload" \/ e.rev >= row[p].rev
       IN  /\ row' = [row EXCEPT ![p] = RowFromEvent(p, l, e)]
           /\ gone' = IF yes THEN gone ELSE [gone EXCEPT ![p] = Max(@, e.rev)]
           /\ returned' = IF ~yes \/ ~stored THEN returned
                          ELSE IF e.rev < gone[p] THEN returned \cup {p} ELSE returned \ {p}
           /\ lanes' = Without(p, l)
    /\ reads' = Marked(reads, {p})
    /\ UNCHANGED <<hub, rev, org, wanted, account, known, unmarked, erased, losses, lost, seen>>

\* The product erases first, so the hub still lists the person for a while.
Erase(p) ==
    /\ Cardinality(erased) < MaxErasures
    /\ p \notin erased
    /\ erased' = erased \cup {p}
    /\ row' = [row EXCEPT ![p] = [member |-> TRUE, seat |-> FALSE, rev |-> 0]]
    /\ reads' = IF Has("fence") THEN reads ELSE Marked(reads, {p})
    /\ wanted' = wanted \ {p}
    /\ UNCHANGED <<hub, rev, org, lanes, account, known, unmarked, losses, ghosts>>

Next ==
    \/ \E p \in People : Join(p) \/ Leave(p) \/ Seat(p) \/ Erase(p) \/ SignIn(p)
    \/ \E p \in People, l \in Lanes : Lose(p, l) \/ Apply(p, l) \/ Request(p, l)
    \/ \E s \in Slots :
        \/ StartListing(s)
        \/ Page(s)
        \/ Write(s)
        \/ Abort(s)
        \/ \E p \in People : StartForPerson(s, p)
    \/ Switch
    \/ RequestEverybody
    \/ MarkLater

Spec == Init /\ [][Next]_vars

(* Reads do not fail forever, and the product lists the organization again and
   again. *)
Fairness ==
    /\ <>[][\A s \in Slots : ~Abort(s)]_vars
    /\ \A s \in Slots : WF_vars(Page(s)) /\ WF_vars(Write(s))
    /\ SF_vars(\E s \in Slots : StartListing(s))
    /\ \A p \in People : SF_vars(\E s \in Slots : p \in wanted /\ StartForPerson(s, p))
    /\ \A p \in People, l \in Lanes : WF_vars(Apply(p, l)) /\ WF_vars(Request(p, l))
    /\ WF_vars(RequestEverybody)

FairSpec == Spec /\ Fairness

(* Invariants *)

\* After the product learned of a removal, only newer information gives access again.
RemovedStaysOut == \A p \in People : Access(p) => p \notin returned

ErasedStaysOut == \A p \in erased : ~Access(p)

StrangersStayOut == \A p \in People : Access(p) => p \in account

Matches(p) == Access(p) = (Listed(p) /\ p \in account \ erased)

\* Without an unanswered event and an open request the copy equals the hub. After a lost event it
\* needs a read that saw the same change.
Quiet == /\ rev > 0 \/ turned > 0
         /\ switches = 0
         /\ wanted = {}
         /\ \A p \in People, l \in Lanes : lanes[p][l] = <<>>
Covered(p) == seen[p] >= lost[p] /\ (losses = 0 \/ known)
Converged == Quiet => \A p \in People : Covered(p) => Matches(p)

Settles == <>[](rev > 0 \/ turned > 0 => \A p \in People : Matches(p))

=============================================================================
