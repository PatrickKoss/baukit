------------------------------ MODULE SyncPull ------------------------------
(* Paged sync pull against concurrent writers and tombstone purge.
   See README.md for the mapping to baukit-sync. *)
EXTENDS Integers, FiniteSets

CONSTANTS
    Rows,        \* row ids 1..n, ordered as naturals (the id tie-breaker)
    MaxRev,      \* bound on the owner's revision counter
    Design,      \* "current" or "fixed"
    Isolation,   \* "RC" or "RR"
    SameRevWrites, \* whether a push may stamp one revision on two rows
    Paged,       \* TRUE: LIMIT PageSize per table query; FALSE: each query returns every eligible row
    PageSize,    \* the LIMIT, at least 1; the current design is modelled at 1 only
    PassHorizon, \* TRUE: a resync pass carries the horizon it started at
    Tables       \* table ids the client pulls, one query each

ASSUME SameRevWrites \in BOOLEAN /\ Paged \in BOOLEAN /\ PassHorizon \in BOOLEAN
ASSUME Design \in {"current", "fixed"} /\ Isolation \in {"RC", "RR"}

\* With Tables = {1, 2}: the highest row id lives in table 2, the others in table 1.
TableOf == [r \in Rows |-> IF \A o \in Rows : o <= r THEN 2 ELSE 1]

\* For pages above 1 row: a row's table is its parity, so both tables can fill.
ParityTableOf == [r \in Rows |-> (r % 2) + 1]
Absent == [rev |-> 0, live |-> FALSE]
MaxId == CHOOSE m \in Rows : \A r \in Rows : r <= m
Max(S) == CHOOSE m \in S : \A x \in S : x <= m

\* Lexicographic order on (revision, id) keys.
KeyLt(a, b) == a[1] < b[1] \/ (a[1] = b[1] /\ a[2] < b[2])
KeyLe(a, b) == a = b \/ KeyLt(a, b)

VARIABLES
    counter,   \* sync_revisions.last_revision (committed)
    srv,       \* committed server rows: row -> [rev, live]
    horizon,   \* sync_purge_horizons.horizon_revision
    cursor,    \* client cursor as a (revision, id) key
    replica,   \* client copy: row -> [rev, live]
    pc,        \* puller: "idle", "reading", "done"
    snap,      \* RR snapshot of srv taken at the first statement
    hi,        \* fixed design: high-water mark read first
    toRead,    \* tables not yet queried in this pull
    page,      \* rows returned so far in this pull: set of [row, ver]
    pass,      \* horizon the client's resync pass started at, NoPass outside a pass
    quiet      \* writers and purges have stopped (for the progress property)

vars == <<counter, srv, horizon, cursor, replica, pc, snap, hi, toRead, page, pass, quiet>>

NoPass == -1

Ver == [rev : 0..MaxRev, live : BOOLEAN]

TypeOK ==
    /\ counter \in 0..MaxRev
    /\ srv \in [Rows -> Ver]
    /\ replica \in [Rows -> Ver]
    /\ horizon \in 0..MaxRev
    /\ cursor \in (0..MaxRev) \X (0..MaxId)
    /\ pc \in {"idle", "reading"}
    /\ pass \in {NoPass} \cup 0..MaxRev
    /\ quiet \in BOOLEAN

Init ==
    /\ counter = 0
    /\ srv = [r \in Rows |-> Absent]
    /\ horizon = 0
    /\ cursor = <<0, 0>>
    /\ replica = [r \in Rows |-> Absent]
    /\ pc = "idle"
    /\ snap = [r \in Rows |-> Absent]
    /\ hi = 0
    /\ toRead = {}
    /\ page = {}
    /\ pass = NoPass
    /\ quiet = FALSE

Unchanged_puller == UNCHANGED <<cursor, replica, pc, snap, hi, toRead, page, pass, quiet>>

(* Writers. Each write is one transaction that holds the owner's counter row
   (UPDATE sync_revisions ... RETURNING) until commit, so writers for one owner
   commit in revision order. Two writers are therefore modelled as one
   interleaving of atomic commits. *)

\* One row, one new revision (live write or tombstone).
WriteOne(r, live) ==
    /\ ~quiet
    /\ counter < MaxRev
    /\ counter' = counter + 1
    /\ srv' = [srv EXCEPT ![r] = [rev |-> counter + 1, live |-> live]]
    /\ UNCHANGED horizon /\ Unchanged_puller

\* The crate example: one revision stamped on every row of a push (F-06).
WriteSameRev(r1, r2) ==
    /\ ~quiet
    /\ SameRevWrites
    /\ r1 < r2
    /\ counter < MaxRev
    /\ counter' = counter + 1
    /\ srv' = [srv EXCEPT ![r1] = [rev |-> counter + 1, live |-> TRUE],
                          ![r2] = [rev |-> counter + 1, live |-> TRUE]]
    /\ UNCHANGED horizon /\ Unchanged_puller

\* One transaction writing two tables with two revisions (F-07).
\* trace: not observed (SyncTrace::committed_write takes one revision per call, so a two-revision transaction logs as two WriteOne lines; the action reproduces F-07 in SyncPull_crossTable_current.cfg)
WriteCross(r1, r2) ==
    /\ ~quiet
    /\ TableOf[r1] # TableOf[r2]
    /\ counter + 2 <= MaxRev
    /\ counter' = counter + 2
    /\ srv' = [srv EXCEPT ![r1] = [rev |-> counter + 1, live |-> TRUE],
                          ![r2] = [rev |-> counter + 2, live |-> TRUE]]
    /\ UNCHANGED horizon /\ Unchanged_puller

(* purge_tombstones: deletes a tombstone and raises the horizon in one batch
   transaction. It locks sync_revisions FOR UPDATE, which conflicts with the
   pull guard's FOR KEY SHARE, so it cannot commit while a pull is open. *)
Purge(r) ==
    /\ ~quiet
    /\ pc = "idle"
    /\ srv[r].rev > 0 /\ ~srv[r].live
    /\ srv' = [srv EXCEPT ![r] = Absent]
    /\ horizon' = IF srv[r].rev > horizon THEN srv[r].rev ELSE horizon
    /\ UNCHANGED counter /\ Unchanged_puller

(* The account erasure deletes every row of the owner and retires its cursors:
   one more revision, and the horizon raised to it, so every cursor a device
   holds is stale. It locks sync_revisions FOR UPDATE before it changes
   anything, so like a purge it waits for an open pull. *)
Erase ==
    /\ ~quiet
    /\ pc = "idle"
    /\ counter < MaxRev
    /\ counter' = counter + 1
    /\ srv' = [r \in Rows |-> Absent]
    /\ horizon' = counter + 1
    /\ Unchanged_puller

(* No writer, purge or erasure commits from here on. *)
\* trace: not observed (liveness only: it stops writers for ResyncCompletes and has no code counterpart)
Quiesce ==
    /\ ~quiet
    /\ quiet' = TRUE
    /\ UNCHANGED <<counter, srv, horizon, cursor, replica, pc, snap, hi, toRead, page, pass>>

(* A cursor above 0 and below the horizon is stale, unless it belongs to a
   resync pass that started at the current horizon (PassHorizon). A pass at an
   older horizon may have skipped a purged tombstone, so it is stale too. *)
Stale ==
    /\ cursor[1] > 0 /\ cursor[1] < horizon
    /\ ~(PassHorizon /\ pass = horizon)

(* Puller. open_pull_window runs first in the pull transaction. A stale cursor
   gets resync_required; the client restarts from 0 with an empty replica. A
   pull from cursor 0 starts a pass at the current horizon. *)
Begin ==
    /\ pc = "idle"
    /\ IF Stale
       THEN /\ cursor' = <<0, 0>>
            /\ replica' = [r \in Rows |-> Absent]
            /\ pass' = NoPass
            /\ UNCHANGED <<pc, snap, hi, toRead, page>>
       ELSE /\ pc' = "reading"
            /\ snap' = srv
            /\ hi' = counter
            /\ toRead' = Tables
            /\ page' = {}
            /\ pass' = IF cursor[1] = 0 THEN horizon ELSE pass
            /\ UNCHANGED <<cursor, replica>>
    /\ UNCHANGED <<counter, srv, horizon, quiet>>

View == IF Isolation = "RR" THEN snap ELSE srv

Eligible(v, t) ==
    {r \in Rows : /\ TableOf[r] = t
                  /\ v[r].rev > 0
                  /\ IF Design = "current"
                     THEN v[r].rev > cursor[1]
                     ELSE KeyLt(cursor, <<v[r].rev, r>>) /\ v[r].rev <= hi}

\* Rows that ORDER BY revision LIMIT 1 may return. The current query orders by
\* revision only, so ties come back in any order.
Firsts(v, t) ==
    LET E == Eligible(v, t) IN
    IF Design = "current"
    THEN {r \in E : \A o \in E : v[r].rev <= v[o].rev}
    ELSE {r \in E : \A o \in E : KeyLe(<<v[r].rev, r>>, <<v[o].rev, o>>)}

\* The LIMIT of a table query. A trace spec replaces it with the logged one.
Limit == PageSize
\* Fixed design: the Limit smallest keys, ORDER BY revision, id LIMIT Limit.
FirstPage(v, t) ==
    LET E == Eligible(v, t) IN
    {r \in E : Cardinality({o \in E : KeyLt(<<v[o].rev, o>>, <<v[r].rev, r>>)}) < Limit}
Entry(v, t, r) == [row |-> r, ver |-> v[r], table |-> t]
\* One table query as its own statement.
ReadTable(t) ==
    /\ pc = "reading"
    /\ t \in toRead
    /\ LET v == View IN
       IF ~Paged
       THEN page' = page \cup {Entry(v, t, r) : r \in Eligible(v, t)}
       ELSE IF Design = "fixed"
       THEN page' = page \cup {Entry(v, t, r) : r \in FirstPage(v, t)}
       ELSE IF Firsts(v, t) = {}
       THEN page' = page
       ELSE \E r \in Firsts(v, t) : page' = page \cup {Entry(v, t, r)}
    /\ toRead' = toRead \ {t}
    /\ UNCHANGED <<counter, srv, horizon, cursor, replica, pc, snap, hi, pass, quiet>>

KeyOf(p) == <<p.ver.rev, p.row>>

\* merge_pull_page: a table that returned Limit rows may have more, so its
\* last key bounds the page. The cut is the smallest such bound.
TableRows(t) == {p \in page : p.table = t}
Filled == {t \in Tables : Paged /\ Cardinality(TableRows(t)) >= Limit}
LastKey(t) == CHOOSE k \in {KeyOf(p) : p \in TableRows(t)} :
                  \A p \in TableRows(t) : KeyLe(KeyOf(p), k)
Cuts == {LastKey(t) : t \in Filled}
Cut == CHOOSE k \in Cuts : \A o \in Cuts : KeyLe(k, o)
Apply(rows) == [r \in Rows |->
                   IF \E p \in rows : p.row = r
                   THEN (CHOOSE p \in rows : p.row = r).ver
                   ELSE replica[r]]
\* Commit and apply. Current: the client stores the largest revision it saw
\* and applies every returned row. Fixed: apply the rows up to the cut and
\* move the cursor to it, or apply every row and jump to (hi, MaxId) when no
\* table filled its page. The page carries the pass horizon while the cursor
\* is still below it.
Finish ==
    /\ pc = "reading"
    /\ toRead = {}
    /\ IF Design = "current"
       THEN /\ replica' = [r \in Rows |->
                    IF \E p \in page : p.row = r
                    THEN (CHOOSE p \in page : p.row = r).ver
                    ELSE replica[r]]
            /\ cursor' = IF page = {} THEN cursor
                         ELSE <<Max({cursor[1]} \cup {p.ver.rev : p \in page}), MaxId>>
       ELSE IF Cuts = {}
            THEN /\ cursor' = IF KeyLt(cursor, <<hi, MaxId>>) THEN <<hi, MaxId>> ELSE cursor
                 /\ replica' = Apply(page)
            ELSE /\ replica' = Apply({p \in page : KeyLe(KeyOf(p), Cut)})
                 /\ cursor' = Cut
    /\ pass' = IF cursor'[1] < horizon THEN pass ELSE NoPass
    /\ pc' = "idle"
    /\ page' = {}
    /\ UNCHANGED <<counter, srv, horizon, snap, hi, toRead, quiet>>

Next ==
    \/ \E r \in Rows, l \in BOOLEAN : WriteOne(r, l)
    \/ \E r1, r2 \in Rows : WriteSameRev(r1, r2)
    \/ \E r1, r2 \in Rows : WriteCross(r1, r2)
    \/ \E r \in Rows : Purge(r)
    \/ Erase
    \/ Begin
    \/ \E t \in Tables : ReadTable(t)
    \/ Finish
    \/ Quiesce

Spec == Init /\ [][Next]_vars

PullStep == Begin \/ (\E t \in Tables : ReadTable(t)) \/ Finish

FairSpec == Spec /\ WF_vars(PullStep)

\* Once writers and purges stop, the client reaches the head of the log.
Synced == pc = "idle" /\ cursor = <<counter, MaxId>>
ResyncCompletes == quiet ~> Synced

(* Invariants, checked whenever no pull is open (the client's committed view). *)

\* Cursor c means every row version at or below c was applied.
NoLostUpdate ==
    pc = "idle" =>
        \A r \in Rows :
            (srv[r].rev > 0 /\ KeyLe(<<srv[r].rev, r>>, cursor)) => replica[r] = srv[r]

\* A purged row never stays live on a client whose cursor the guard accepts.
NoResurrection ==
    (pc = "idle" /\ ~Stale) =>
        \A r \in Rows : (srv[r] = Absent /\ replica[r].live) =>
            \* the row was never live on the server at a revision <= cursor
            FALSE

\* No purge raised the horizon above an open pull's start cursor, unless the
\* pull belongs to a pass that started at the current horizon.
HorizonSafety ==
    pc = "reading" => (cursor[1] = 0 \/ cursor[1] >= horizon \/ (PassHorizon /\ pass = horizon))

=============================================================================
