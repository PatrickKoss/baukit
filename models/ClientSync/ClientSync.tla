----------------------------- MODULE ClientSync ------------------------------
\* M-11: a device that edits a row offline, pushes the edit and pulls pages.
\* Guards: typescript/packages/sync-client/src/conformance-cases.ts
\* Guards: typescript/packages/sync-client/src/conformance-convergence-cases.ts
\* Guards: typescript/packages/sync-client/src/conformance-refused-cases.ts
\* Guards: typescript/packages/sync-client/src/conformance-resync-cases.ts
\* Guards: typescript/packages/sync-client/src/conformance-swap-cases.ts
\* Guards: typescript/packages/sync-client/src/conformance-trace.ts
\* Guards: typescript/packages/data-contracts/src/refused-rows.ts
\* Mutant: models/ClientSync/ClientSync.tla: `PendingSkips == {Design = "skip_pending"}` -> `PendingSkips == BOOLEAN`
\* Synced: ab938ded8744ed6243435c4c151cbe577fb17101
(* One device and one row. Other writers change the row at the server. The
   device shows its own edit at once, keeps it in the outbox until an answer
   settles it, and pulls pages in between. Answers can be late, lost or
   repeated. The app can refuse a pulled row, for example because the row's
   parent is missing, and then keeps it aside. See README.md for the mapping
   to the conformance kit. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    MaxEdits,   \* bound on edits of the device
    MaxTime,    \* logical times are 1..MaxTime
    MaxAnswers, \* bound on answers in flight
    Design      \* "fixed", or one of the designs that lost data

ASSUME Design \in {"fixed", "settle_by_row", "unguarded_page",
                   "unguarded_refusal", "skip_pending", "refusal_without_row",
                   "newer_revision_only", "refusal_blocks_reset",
                   "refused_row_stops_page", "cursor_before_refused_row",
                   "refused_row_overwrites", "reset_leaves_refused_row",
                   "equal_page_replaces_edit", "swap_replaces_unsent",
                   "swap_reads_unsent_early", "swap_keeps_missing_row",
                   "swap_skips_refused_edit", "first_load_in_pages"}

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
    answers,    \* push answers in flight: [ids, rejected, row, rev]
    page,       \* the pulled page in flight: [rev, row]
    download,   \* all pages of a full resync, before the swap: [rev, row, unsent]
    cursor,     \* revision the device pulled up to
    kept,       \* the server's row that the app refused: [rev, row]
    floor       \* newest time of an edit that an answer accepted

vars == <<server, rev, horizon, applied, local, outbox, made, replaced,
          refused, answers, page, download, cursor, kept, floor>>

NoRow == [time |-> 0, value |-> "none"]
NoPage == [rev |-> 0, row |-> NoRow]
NoDownload == [rev |-> 0, row |-> NoRow, unsent |-> FALSE]
NothingKept == NoPage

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
    /\ download = NoDownload
    /\ cursor = 0
    /\ kept = NothingKept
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
\* replaces the pending ones. The clock can be behind the row the device shows;
\* such an edit may or may not be shown.
Edit(id, time, value, coalesce, shown) ==
    LET new == [id |-> id, time |-> time, value |-> value] IN
    /\ id \notin made
    /\ shown \/ time < local.time
    /\ made' = made \cup {id}
    /\ local' = IF shown THEN RowOf(new) ELSE local
    /\ outbox' = IF coalesce THEN {new} ELSE outbox \cup {new}
    /\ replaced' = IF coalesce THEN replaced \cup Ids(outbox) ELSE replaced
    /\ UNCHANGED <<server, rev, horizon, applied, refused, answers, page, download, cursor,
                   kept, floor>>

\* Another writer. Rows do not come back after their tombstone was purged.
ServerWrite(time, value) ==
    /\ horizon = 0
    /\ time > server.time
    /\ server' = [time |-> time, value |-> value]
    /\ rev' = rev + 1
    /\ UNCHANGED <<horizon, applied, local, outbox, made, replaced, refused,
                   answers, page, download, cursor, kept, floor>>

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
           {[ids |-> Ids(edits), rejected |-> Ids((fresh \ won) \cup behind), row |-> server,
             rev |-> rev]}
    /\ UNCHANGED <<horizon, local, outbox, made, replaced, refused, page, download, cursor,
                   kept, floor>>

\* The device takes the newer one of a row that arrives and the row it kept.
Candidate(arrived) ==
    IF arrived.row.time > 0 /\ arrived.rev >= kept.rev THEN arrived ELSE kept

\* The row the device shows after the refusals of an answer.
AfterRefusal(answer, row, pending, skip) ==
    CASE Design = "unguarded_refusal" -> row
      [] Design = "refusal_without_row" -> local
      [] Design = "newer_revision_only" /\ answer.rev <= cursor -> local
      [] OTHER -> Merge(local, row, pending, skip)

\* One transaction settles exactly the submitted edits, records refusals and
\* merges the server's row, also when the device already pulled its revision.
\* refuse: the app refuses that row, so the device keeps it.
Settle(answer, skip, refuse) ==
    LET settled == IF Design = "settle_by_row" THEN outbox
                   ELSE {e \in outbox : e.id \in answer.ids}
        accepted == {e \in settled : e.id \in answer.ids \ answer.rejected}
        candidate == Candidate([rev |-> answer.rev, row |-> answer.row])
    IN
    /\ answer \in answers
    /\ refuse => answer.rejected # {}
    /\ answers' = answers \ {answer}
    /\ outbox' = outbox \ settled
    /\ refused' = refused \cup answer.rejected
    /\ local' = IF answer.rejected = {} \/ refuse THEN local
                ELSE AfterRefusal(answer, candidate.row, outbox' # {}, skip)
    /\ kept' = CASE refuse -> candidate
                 [] ~refuse /\ answer.rejected # {} -> NothingKept
                 [] OTHER -> kept
    /\ floor' = IF accepted = {} THEN floor ELSE Max(floor, Newest(accepted).time)
    /\ UNCHANGED <<server, rev, horizon, applied, made, replaced, page, download, cursor>>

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
                   refused, answers, download, cursor, kept, floor>>

\* One transaction merges the page, keeps the row that the app refuses and stores
\* the cursor. The app tries a kept row again with every page: refuse says whether
\* it still refuses. The same page can come again, also after an edit and its
\* accepted push.
ApplyPage(skip, refuse) ==
    LET candidate == Candidate(page)
        overwrites == \/ Design = "unguarded_page" /\ outbox = {}
                      \/ Design = "refused_row_overwrites" /\ kept # NothingKept
                      \/ /\ Design = "equal_page_replaces_edit"
                         /\ candidate.row.time = local.time
    IN
    /\ page # NoPage
    /\ refuse => Design # "refused_row_stops_page"
    /\ local' = CASE refuse -> local
                  [] ~refuse /\ overwrites /\ candidate.row.time > 0 -> candidate.row
                  [] OTHER -> Merge(local, candidate.row, outbox # {}, skip)
    /\ kept' = CASE refuse /\ Design = "cursor_before_refused_row" -> kept
                 [] refuse /\ Design # "cursor_before_refused_row" -> candidate
                 [] OTHER -> NothingKept
    /\ cursor' = page.rev
    /\ page' \in {page, NoPage}
    /\ UNCHANGED <<server, rev, horizon, applied, outbox, made, replaced,
                   refused, answers, floor, download>>

\* A local transaction failed and left everything as it was.
Rollback ==
    /\ page' \in {page, NoPage}
    /\ UNCHANGED <<server, rev, horizon, applied, local, outbox, made, replaced,
                   refused, answers, download, cursor, kept, floor>>

\* The answer of the product's safety hook, isResetSafe. A product may put a reset
\* off, for example while the user types. That is a Reset that has not happened yet.
ResetSafe == Design = "refusal_blocks_reset" => refused = {}

\* The device starts a full resync. A row with a pending or refused edit stays.
\* The rows that the app refused go, because the server sends every row again.
Reset ==
    LET stays == outbox # {} \/ refused # {} IN
    /\ ResetSafe
    /\ local' = IF stays THEN local ELSE NoRow
    /\ floor' = IF stays THEN floor ELSE 0
    /\ kept' = IF Design = "reset_leaves_refused_row" THEN kept ELSE NothingKept
    /\ cursor' = 0
    /\ page' = NoPage
    /\ UNCHANGED <<server, rev, horizon, applied, outbox, made, replaced, refused, answers, download>>

\* A full resync that swaps: the device reads every page from the start, and shows its
\* old rows meanwhile.
\* trace: not observed (the kit hands the pages to the call that swaps them)
Download ==
    /\ download' = [rev |-> rev, row |-> server, unsent |-> outbox # {}]
    /\ UNCHANGED <<server, rev, horizon, applied, local, outbox, made, replaced,
                   refused, answers, page, cursor, kept, floor>>

\* One transaction exchanges the server's rows and stores the cursor of the last page.
\* A row with a pending or refused edit stays unless the server sent a newer one. A row
\* that the download lacks goes. An edit that was accepted during the download can go
\* too. Its revision is past the cursor, so the next pull brings it back.
Swap(refuse) ==
    LET unsent == IF Design = "swap_reads_unsent_early" THEN download.unsent ELSE outbox # {}
        stays == Design # "swap_replaces_unsent" /\ (unsent \/ refused # {})
        row == download.row
    IN
    /\ download # NoDownload
    /\ ResetSafe
    /\ refuse => row # NoRow
    /\ local' = CASE row = NoRow \/ refuse ->
                        IF stays \/ Design = "swap_keeps_missing_row" THEN local ELSE NoRow
                  [] row # NoRow /\ ~refuse /\ stays ->
                        IF Design = "swap_skips_refused_edit" THEN local
                        ELSE Merge(local, row, unsent, FALSE)
                  [] OTHER -> row
    /\ floor' = IF stays THEN floor ELSE 0
    /\ kept' = IF refuse THEN [rev |-> download.rev, row |-> row] ELSE NothingKept
    /\ cursor' = download.rev
    /\ page' = NoPage
    /\ download' = NoDownload
    /\ UNCHANGED <<server, rev, horizon, applied, outbox, made, replaced, refused, answers>>

\* A device without a cursor may have a row from its own accepted push or from a push answer.
\* The server can have deleted and purged it since, and no page names it. So the first load
\* swaps, unless the device has only rows with a pending or refused edit.
PagesSuffice ==
    \/ cursor > 0
    \/ Design = "first_load_in_pages"
    \/ /\ kept = NothingKept \/ Design = "reset_leaves_refused_row"
       /\ (local = NoRow \/ outbox # {} \/ refused # {})

PurgeTombstone ==
    /\ horizon = 0
    /\ server # NoRow
    /\ server' = NoRow
    /\ rev' = rev + 1
    /\ horizon' = rev + 1
    /\ UNCHANGED <<applied, local, outbox, made, replaced, refused, answers,
                   page, download, cursor, kept, floor>>

Next ==
    \* A clock runs ahead of its own edits, but not of the rows of others.
    \/ /\ Cardinality(made) < MaxEdits
       /\ \E time \in 1..MaxTime, coalesce \in BOOLEAN :
              /\ time > floor
              /\ \A e \in outbox : time > e.time
              /\ Edit(Cardinality(made) + 1, time, "device", coalesce, TRUE)
    \/ \E time \in 1..MaxTime : ServerWrite(time, "other")
    \/ /\ Cardinality(answers) < MaxAnswers
       /\ \E rowOnReplay \in BOOLEAN :
              /\ Design # "skip_pending" \/ ~rowOnReplay
              /\ Submit(outbox, rowOnReplay)
    \/ \E answer \in answers, skip \in PendingSkips, refuse \in BOOLEAN :
           Settle(answer, skip, refuse)
    \/ PagesSuffice /\ \E complete \in BOOLEAN : Fetch(complete)
    \/ \E skip \in PendingSkips, refuse \in BOOLEAN : ApplyPage(skip, refuse)
    \/ Rollback
    \/ Reset
    \/ Download
    \/ \E refuse \in BOOLEAN : Swap(refuse)
    \* The device does not wait longer than the tombstone retention with an
    \* unsent edit, an open request or an unfinished download.
    \/ /\ outbox = {} /\ answers = {} /\ page = NoPage /\ download = NoDownload
       /\ PurgeTombstone

Spec == Init /\ [][Next]_vars

(* Invariants *)

\* An edit leaves the outbox only when the server applied it, when the device
\* recorded the refusal, or when a later edit replaced it.
NoLostEdit == made \subseteq Ids(outbox) \cup applied \cup refused \cup replaced

\* The device shows an edit it still has to send, or something newer. Another
\* row with the same time is not newer.
PendingShown == \A e \in outbox : local = RowOf(e) \/ local.time > e.time

\* An edit that the server accepted does not disappear from the screen.
AcceptedStays == local.time >= floor

\* With nothing to send and nothing to pull, the device shows the server's row,
\* or it kept that row because the app refused it.
Converged ==
    (outbox = {} /\ cursor = rev /\ server # NoRow) => local = server \/ kept.row = server

\* A row that the app refuses does not keep the device from pulling on.
PullMovesOn ==
    page # NoPage =>
        \A refuse \in BOOLEAN : \E skip \in PendingSkips : ENABLED ApplyPage(skip, refuse)

\* A row that the server deleted does not come back out of the table of kept rows.
NoGhost == (horizon > 0 /\ cursor >= horizon /\ kept # NothingKept) => kept.rev > horizon

\* A device that pulled everything does not show a row that the server deleted.
NoGhostRow ==
    (server = NoRow /\ cursor = rev /\ outbox = {} /\ refused = {}) => local = NoRow

\* The server refuses every pull from here, so only a reset helps the device.
\* With nothing to send, nothing else will ever change what the hook answers.
ResyncPossible == (outbox = {} /\ answers = {} /\ cursor \in 1..horizon - 1) => ResetSafe

=============================================================================
