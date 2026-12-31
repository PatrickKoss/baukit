--------------------------- MODULE ClientSyncBase ---------------------------
\* M-26: a device whose edits the server accepts only on the revision the device saw.
\* Guards: typescript/packages/data-contracts/src/revisioned-writes.ts
\* Guards: rust/crates/baukit-http/src/precondition.rs
\* Mutant: models/ClientSyncBase/ClientSyncBase.tla: `sentBase = rev` -> `sentBase <= rev`
\* Mutant: models/ClientSyncBase/ClientSyncBase.tla: `held' = Max(held, page)` -> `held' = held`
\* Synced: da79c1c4bd9efd4fab3c461fb29d341416ae0527
(* One device and one row. Other writers change the row at the server. The
   device sends one edit at a time and names the revision it was made on. The
   server takes the edit only when the row still has that revision. Otherwise
   it answers with a conflict and its own version. Answers can be late, lost or
   repeated, and pages arrive in between. See README.md. ClientSync has the
   server that compares logical times instead. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    MaxEdits,   \* bound on edits of the device
    MaxWrites,  \* bound on writes of others
    MaxAnswers, \* bound on answers in flight
    Design      \* "fixed", or one of the designs that lost data

ASSUME Design \in {"fixed", "server_ignores_base", "base_is_cursor",
                   "page_moves_base", "conflict_moves_base",
                   "accept_keeps_base", "replay_is_conflict",
                   "edit_replaces_sent", "settle_by_row",
                   "conflict_without_row", "page_is_dropped",
                   "unguarded_page"}

VARIABLES
    rev,      \* revision of the row at the server, 0 before the first write
    others,   \* revisions that other writers wrote
    got,      \* edit -> revision at which the server applied it, 0 if it did not
    base,     \* revision of the version that the device shows below its edits
    held,     \* newest revision whose version the device has stored
    sent,     \* the edit that was sent and has no settled answer, 0 for none
    next,     \* the edit that waits behind it, 0 for none
    made,     \* number of edits; an edit's id is its number
    saw,      \* edit -> base at the time of the edit
    replaced, \* edits that a later edit replaced before they were sent
    refused,  \* edits with a conflict on record at the device
    answers,  \* push answers in flight: [id, accepted, rev]
    page,     \* revision of the pulled page in flight, 0 for none
    cursor,   \* revision the device pulled up to
    overwrote \* edits that replaced a version the device had not shown

vars == <<rev, others, got, base, held, sent, next, made, saw, replaced,
          refused, answers, page, cursor, overwrote>>

Edits == 1..MaxEdits
Waiting == {sent, next} \ {0}
Applied == {e \in Edits : got[e] > 0}
Max(a, b) == IF a >= b THEN a ELSE b

Init ==
    /\ rev = 0
    /\ others = {}
    /\ got = [e \in Edits |-> 0]
    /\ base = 0
    /\ held = 0
    /\ sent = 0
    /\ next = 0
    /\ made = 0
    /\ saw = [e \in Edits |-> 0]
    /\ replaced = {}
    /\ refused = {}
    /\ answers = {}
    /\ page = 0
    /\ cursor = 0
    /\ overwrote = {}

\* An edit that was sent stays as it is, because the server may have applied it.
\* A newer edit waits behind it and replaces only one that also waits.
Edit ==
    LET id == made + 1
        gone == IF Design = "edit_replaces_sent" THEN Waiting ELSE {next} \ {0}
    IN
    /\ made < MaxEdits
    /\ made' = id
    /\ next' = id
    /\ sent' = IF Design = "edit_replaces_sent" THEN 0 ELSE sent
    /\ replaced' = replaced \cup gone
    /\ saw' = [saw EXCEPT ![id] = base]
    /\ UNCHANGED <<rev, others, got, base, held, refused, answers, page, cursor, overwrote>>

ServerWrite ==
    /\ Cardinality(others) < MaxWrites
    /\ rev' = rev + 1
    /\ others' = others \cup {rev + 1}
    /\ UNCHANGED <<got, base, held, sent, next, made, saw, replaced, refused,
                   answers, page, cursor, overwrote>>

\* The device sends its oldest edit, or sends it again after an answer got lost.
\* A repeated edit gets the revision of its first time. base does not move while an
\* edit waits for an answer, so a repeat names the same revision.
Submit ==
    LET id == IF sent # 0 THEN sent ELSE next
        sentBase == IF Design = "base_is_cursor" THEN cursor ELSE base
        again == got[id] > 0 /\ Design # "replay_is_conflict"
        fresh == ~again /\ (sentBase = rev \/ Design = "server_ignores_base")
    IN
    /\ Waiting # {}
    /\ Cardinality(answers) < MaxAnswers
    /\ sent' = id
    /\ next' = IF sent # 0 THEN next ELSE 0
    /\ rev' = IF fresh THEN rev + 1 ELSE rev
    /\ got' = IF fresh THEN [got EXCEPT ![id] = rev + 1] ELSE got
    /\ overwrote' = IF fresh /\ rev \in others /\ rev > saw[id]
                    THEN overwrote \cup {id} ELSE overwrote
    /\ answers' = answers \cup {[id |-> id, accepted |-> again \/ fresh,
                                 rev |-> IF again THEN got[id] ELSE rev']}
    /\ UNCHANGED <<others, base, held, made, saw, replaced, refused, page, cursor>>

\* The edit that waited was made on top of the accepted one, so it goes on from there.
\* With nothing to send, the device shows the newest version it has stored.
SettleAccepted(answer) ==
    LET later == IF Design = "settle_by_row" THEN 0 ELSE next IN
    /\ answer.accepted
    /\ held' = Max(held, answer.rev)
    /\ next' = later
    /\ base' = CASE later = 0 -> Max(held, answer.rev)
                 [] later # 0 /\ Design = "accept_keeps_base" -> base
                 [] OTHER -> answer.rev
    /\ UNCHANGED refused

\* both: the device refuses the edit that waited too. Otherwise it keeps its base, and the
\* server refuses it. In no case may it be sent on the version that came with the conflict,
\* because its author did not see that version.
SettleConflict(answer, both) ==
    LET later == IF both THEN 0 ELSE next
        newest == IF Design = "conflict_without_row" THEN held ELSE Max(held, answer.rev)
    IN
    /\ ~answer.accepted
    /\ held' = newest
    /\ next' = later
    /\ refused' = refused \cup {sent} \cup (IF both THEN {next} \ {0} ELSE {})
    /\ base' = CASE Design = "conflict_without_row" -> base
                 [] later # 0 /\ Design # "conflict_moves_base" -> base
                 [] OTHER -> newest

Settle(answer, both) ==
    /\ answers' = answers \ {answer}
    /\ IF answer.id = sent
       THEN /\ sent' = 0
            /\ SettleAccepted(answer) \/ SettleConflict(answer, both)
       ELSE UNCHANGED <<sent, next, base, held, refused>>
    /\ UNCHANGED <<rev, others, got, made, saw, replaced, page, cursor, overwrote>>

\* One pull runs at a time, so a new page takes the place of one that got lost.
\* trace: not observed (the write queue has no pull pages)
Fetch ==
    /\ rev > 0
    /\ page' = rev
    /\ UNCHANGED <<rev, others, got, base, held, sent, next, made, saw, replaced,
                   refused, answers, cursor, overwrote>>

\* While an edit waits, the page changes neither the screen nor the base. The device
\* stores the version beside them, because the cursor moves past it. The same page can
\* come again.
\* trace: not observed (the write queue has no pull pages)
ApplyPage ==
    /\ page # 0
    /\ page' \in {page, 0}
    /\ cursor' = page
    /\ IF Design = "page_is_dropped" /\ Waiting # {}
       THEN UNCHANGED held
       ELSE held' = Max(held, page)
    /\ base' = CASE Waiting # {} /\ Design # "page_moves_base" -> base
                 [] Waiting = {} /\ Design = "unguarded_page" -> page
                 [] OTHER -> Max(base, page)
    /\ UNCHANGED <<rev, others, got, sent, next, made, saw, replaced, refused,
                   answers, overwrote>>

Next ==
    \/ Edit
    \/ ServerWrite
    \/ Submit
    \/ \E answer \in answers, both \in BOOLEAN : Settle(answer, both)
    \/ Fetch
    \/ ApplyPage

Spec == Init /\ [][Next]_vars

(* Invariants *)

\* No edit replaced a version of another writer that its author had not seen.
NoOverwrite == overwrote = {}

\* A conflict means that somebody else wrote a version that the author had not seen, and that
\* the edit is not at the server.
NoFalseConflict ==
    \A e \in refused : got[e] = 0 /\ \E other \in others : other > saw[e]

\* An edit leaves the device only when the server applied it, when the conflict is on
\* record, or when a later edit replaced it.
NoLostEdit == 1..made \subseteq Waiting \cup Applied \cup refused \cup replaced

\* An edit that was replaced never reached the server.
ReplacedUnsent == replaced \cap Applied = {}

\* A settled edit stays on the screen, or a newer version does.
AcceptedStays == \A e \in Applied \ Waiting : base >= got[e]

\* With nothing to send and nothing to pull, the device shows the server's version.
Converged == (Waiting = {} /\ cursor = rev) => base = rev
=============================================================================
