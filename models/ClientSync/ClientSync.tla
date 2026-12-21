----------------------------- MODULE ClientSync ------------------------------
\* M-11: a device that edits a row offline, pushes the edit and pulls pages.
\* Guards: typescript/packages/sync-client/src/conformance-cases.ts
\* Guards: typescript/packages/sync-client/src/conformance-convergence-cases.ts
\* Guards: typescript/packages/sync-client/src/conformance-trace.ts
\* Mutant: models/ClientSync/ClientSync.tla: `PendingSkips == {Design = "skip_pending"}` -> `PendingSkips == BOOLEAN`
\* Synced: 137528825912265d7f7d27b931a7bdbc9a9701d1
(* One device and one row. Other writers change the row at the server. The
   device shows its own edit at once, keeps it in the outbox until an answer
   settles it, and pulls pages in between. Answers can be late, lost or
   repeated. See README.md for the mapping to the conformance kit. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    MaxEdits,   \* bound on edits of the device
    MaxTime,    \* logical times are 1..MaxTime
    MaxAnswers, \* bound on answers in flight
    Design      \* "fixed", or one of the designs that lost data

ASSUME Design \in {"fixed", "settle_by_row", "unguarded_page",
                   "unguarded_refusal", "skip_pending"}

VARIABLES
    server,     \* the row at the server
    rev,        \* revision of the row's last change
    horizon,    \* revision of the tombstone purge, 0 before it
    applied,    \* ids of the edits the server applied
    local,      \* the row the device shows
    outbox,     \* edits waiting for an answer: [id, time, value]
    made,       \* ids of all edits
    replaced,   \* ids of edits that a later edit replaced in the outbox
    refused,    \* ids with a rejection record on the device
    answers,    \* push answers in flight: [ids, rejected, row]
    page,       \* the pulled page in flight: [rev, row]
    cursor,     \* revision the device pulled up to
    floor       \* newest time of an edit that an answer accepted

vars == <<server, rev, horizon, applied, local, outbox, made, replaced,
          refused, answers, page, cursor, floor>>

NoRow == [time |-> 0, value |-> "none"]
NoPage == [rev |-> 0, row |-> NoRow]

Init ==
    /\ server = NoRow
    /\ rev = 0
    /\ horizon = 0
    /\ applied = {}
    /\ local = NoRow
    /\ outbox = {}
    /\ made = {}
    /\ replaced = {}
    /\ refused = {}
    /\ answers = {}
    /\ page = NoPage
    /\ cursor = 0
    /\ floor = 0

Ids(edits) == {e.id : e \in edits}
Newest(edits) == CHOOSE e \in edits : \A other \in edits : other.time <= e.time
RowOf(edit) == [time |-> edit.time, value |-> edit.value]
Max(a, b) == IF a >= b THEN a ELSE b

\* Whether a page may leave a newer row out because an edit is pending.
PendingSkips == {Design = "skip_pending"}

\* The server's row against the device's. While an edit is pending only a newer
\* row wins; otherwise an equal time wins too, because the server refused the
\* device's edit with that time.
Merge(old, row, pending, skip) ==
    IF row.time = 0 THEN old
    ELSE IF pending THEN (IF ~skip /\ row.time > old.time THEN row ELSE old)
    ELSE IF row.time >= old.time THEN row ELSE old

\* One transaction writes the row and the outbox entry. coalesce: the new edit
\* replaces the pending ones. The clock normally runs ahead of every row the
\* device saw; an edit behind it may or may not be shown.
Edit(id, time, value, coalesce, shown) ==
    LET new == [id |-> id, time |-> time, value |-> value] IN
    /\ id \notin made
    /\ shown \/ time < local.time
    /\ made' = made \cup {id}
    /\ local' = IF shown THEN RowOf(new) ELSE local
    /\ outbox' = IF coalesce THEN {new} ELSE outbox \cup {new}
    /\ replaced' = IF coalesce THEN replaced \cup Ids(outbox) ELSE replaced
    /\ UNCHANGED <<server, rev, horizon, applied, refused, answers, page, cursor, floor>>

\* Another writer. Rows do not come back after their tombstone was purged.
ServerWrite(time, value) ==
    /\ horizon = 0
    /\ time > server.time
    /\ server' = [time |-> time, value |-> value]
    /\ rev' = rev + 1
    /\ UNCHANGED <<horizon, applied, local, outbox, made, replaced, refused,
                   answers, page, cursor, floor>>

\* The server takes an edit with a newer time, refuses the others with its own
\* row, and accepts an edit it already applied. rowOnReplay: it may also answer
\* a repeated edit with its row when that one is newer.
Submit(edits, rowOnReplay) ==
    LET fresh == {e \in edits : e.id \notin applied}
        won == {e \in fresh : e.time > server.time}
        behind == {e \in edits \ fresh : rowOnReplay /\ server.time > e.time}
    IN
    /\ edits # {}
    /\ edits \subseteq outbox
    /\ server' = IF won = {} THEN server ELSE RowOf(Newest(won))
    /\ rev' = IF won = {} THEN rev ELSE rev + 1
    /\ applied' = applied \cup Ids(won)
    /\ answers' = answers \cup
           {[ids |-> Ids(edits), rejected |-> Ids((fresh \ won) \cup behind), row |-> server]}
    /\ UNCHANGED <<horizon, local, outbox, made, replaced, refused, page, cursor, floor>>

\* One transaction settles exactly the submitted edits, records refusals and
\* merges the server's row.
Settle(answer, skip) ==
    LET settled == IF Design = "settle_by_row" THEN outbox
                   ELSE {e \in outbox : e.id \in answer.ids}
        accepted == {e \in settled : e.id \in answer.ids \ answer.rejected}
    IN
    /\ answer \in answers
    /\ answers' = answers \ {answer}
    /\ outbox' = outbox \ settled
    /\ refused' = refused \cup answer.rejected
    /\ local' = IF answer.rejected = {} THEN local
                ELSE IF Design = "unguarded_refusal" THEN answer.row
                ELSE Merge(local, answer.row, outbox' # {}, skip)
    /\ floor' = IF accepted = {} THEN floor ELSE Max(floor, Newest(accepted).time)
    /\ UNCHANGED <<server, rev, horizon, applied, made, replaced, page, cursor>>

\* The server refuses a cursor behind the purge, see SyncPull. One pull runs at
\* a time, so a new page takes the place of one that got lost. complete: the
\* page reaches the row's revision.
\* trace: not observed (the kit applies a page in the call that fetches it)
Fetch(complete) ==
    /\ cursor = 0 \/ cursor >= horizon
    /\ page' = IF complete
               THEN [rev |-> rev, row |-> IF cursor < rev THEN server ELSE NoRow]
               ELSE [rev |-> cursor, row |-> NoRow]
    /\ UNCHANGED <<server, rev, horizon, applied, local, outbox, made, replaced,
                   refused, answers, cursor, floor>>

\* One transaction merges the page and stores its cursor. The same page can come
\* again, also after an edit and its accepted push.
ApplyPage(skip) ==
    /\ page # NoPage
    /\ local' = IF Design = "unguarded_page" /\ outbox = {} /\ page.row.time > 0
                THEN page.row
                ELSE Merge(local, page.row, outbox # {}, skip)
    /\ cursor' = page.rev
    /\ page' \in {page, NoPage}
    /\ UNCHANGED <<server, rev, horizon, applied, outbox, made, replaced,
                   refused, answers, floor>>

\* A local transaction failed and left everything as it was.
Rollback ==
    /\ page' \in {page, NoPage}
    /\ UNCHANGED <<server, rev, horizon, applied, local, outbox, made, replaced,
                   refused, answers, cursor, floor>>

\* The device starts a full resync. A row with a pending or refused edit stays.
Reset ==
    LET kept == outbox # {} \/ refused # {} IN
    /\ local' = IF kept THEN local ELSE NoRow
    /\ floor' = IF kept THEN floor ELSE 0
    /\ cursor' = 0
    /\ page' = NoPage
    /\ UNCHANGED <<server, rev, horizon, applied, outbox, made, replaced, refused, answers>>

PurgeTombstone ==
    /\ horizon = 0
    /\ server # NoRow
    /\ server' = NoRow
    /\ rev' = rev + 1
    /\ horizon' = rev + 1
    /\ UNCHANGED <<applied, local, outbox, made, replaced, refused, answers,
                   page, cursor, floor>>

Next ==
    \/ /\ Cardinality(made) < MaxEdits
       /\ \E time \in 1..MaxTime, coalesce \in BOOLEAN :
              /\ time > local.time
              /\ Edit(Cardinality(made) + 1, time, "device", coalesce, TRUE)
    \/ \E time \in 1..MaxTime : ServerWrite(time, "other")
    \/ /\ Cardinality(answers) < MaxAnswers
       /\ \E rowOnReplay \in BOOLEAN :
              /\ Design # "skip_pending" \/ ~rowOnReplay
              /\ Submit(outbox, rowOnReplay)
    \/ \E answer \in answers, skip \in PendingSkips : Settle(answer, skip)
    \/ \E complete \in BOOLEAN : Fetch(complete)
    \/ \E skip \in PendingSkips : ApplyPage(skip)
    \/ Rollback
    \/ Reset
    \* The device does not wait longer than the tombstone retention with an
    \* unsent edit or an open request.
    \/ outbox = {} /\ answers = {} /\ page = NoPage /\ PurgeTombstone

Spec == Init /\ [][Next]_vars

(* Invariants *)

\* An edit leaves the outbox only when the server applied it, when the device
\* recorded the refusal, or when a later edit replaced it.
NoLostEdit == made \subseteq Ids(outbox) \cup applied \cup refused \cup replaced

\* The device never shows something older than an edit it still has to send.
PendingShown == \A e \in outbox : local.time >= e.time

\* An edit that the server accepted does not disappear from the screen.
AcceptedStays == local.time >= floor

\* With nothing to send and nothing to pull, the device shows the server's row.
Converged == (outbox = {} /\ cursor = rev /\ server # NoRow) => local = server

=============================================================================
