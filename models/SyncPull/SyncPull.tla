------------------------------ MODULE SyncPull ------------------------------
\* M-01: the pull cut and cursor of one sync pass.
\* Guards: rust/crates/baukit-sync/src/pull.rs
\* Mutant: models/SyncPull/SyncPull.tla: `Cuts : KeyLe(k, o)` -> `Cuts : KeyLe(o, k)`
\* Omits: rust/crates/baukit-sync/src/revision.rs::ensure_owner (creates the counter at 0, where the model starts, and leaves an existing one alone)
\* Synced: c8142edd7d763f8a5c7b2fda9d6c9cea47b09151
(* Paged sync pull against concurrent writers and tombstone purge.
   See README.md for the mapping to baukit-sync. *)
EXTENDS Integers, FiniteSets

CONSTANTS
    \* row ids 1..n, ordered as naturals (the id tie-breaker)
    \* @type: Set(Int);
    Rows,
    \* bound on the owner's revision counter
    \* @type: Int;
    MaxRev,
    \* "current" or "fixed"
    \* @type: Str;
    Design,
    \* "RC" or "RR"
    \* @type: Str;
    Isolation,
    \* whether a push may stamp one revision on two rows
    \* @type: Bool;
    SameRevWrites,
    \* TRUE: LIMIT PageSize per table query; FALSE: each query returns every eligible row
    \* @type: Bool;
    Paged,
    \* the LIMIT, at least 1; the current design is modelled at 1 only
    \* @type: Int;
    PageSize,
    \* TRUE: a resync pass carries the horizon it started at
    \* @type: Bool;
    PassHorizon,
    \* table ids the client pulls, one query each
    \* @type: Set(Int);
    Tables

ASSUME SameRevWrites \in BOOLEAN /\ Paged \in BOOLEAN /\ PassHorizon \in BOOLEAN
ASSUME Design \in {"current", "fixed"} /\ Isolation \in {"RC", "RR"}

\* With Tables = {1, 2}: the highest row id lives in table 2, the others in table 1.
TableOf == [r \in Rows |-> IF \A o \in Rows : o <= r THEN 2 ELSE 1]

\* For pages above 1 row: a row's table is its parity, so both tables can fill.
ParityTableOf == [r \in Rows |-> (r % 2) + 1]
Absent == [rev |-> 0, live |-> FALSE]
MaxId == CHOOSE m \in Rows : \A r \in Rows : r <= m
\* @type: (Set(Int)) => Int;
Max(S) == CHOOSE m \in S : \A x \in S : x <= m

\* Lexicographic order on (revision, id) keys.
\* @type: (<<Int, Int>>, <<Int, Int>>) => Bool;
KeyLt(a, b) == a[1] < b[1] \/ (a[1] = b[1] /\ a[2] < b[2])
\* @type: (<<Int, Int>>, <<Int, Int>>) => Bool;
KeyLe(a, b) == a = b \/ KeyLt(a, b)

VARIABLES
    \* sync_revisions.last_revision (committed)
    \* @type: Int;
    counter,
    \* committed server rows: row -> [rev, live]
    \* @type: Int -> { rev: Int, live: Bool };
    srv,
    \* sync_purge_horizons.horizon_revision
    \* @type: Int;
    horizon,
    \* client cursor as a (revision, id) key
    \* @type: <<Int, Int>>;
    cursor,
    \* client copy: row -> [rev, live]
    \* @type: Int -> { rev: Int, live: Bool };
    replica,
    \* puller: "idle", "reading", "done"
    \* @type: Str;
    pc,
    \* RR snapshot of srv taken at the first statement
    \* @type: Int -> { rev: Int, live: Bool };
    snap,
    \* fixed design: high-water mark read first, 0 without an open pull
    \* @type: Int;
    hi,
    \* tables not yet queried in this pull
    \* @type: Set(Int);
    toRead,
    \* rows returned so far in this pull: set of [row, ver]
    \* @type: Set({ row: Int, ver: { rev: Int, live: Bool }, table: Int });
    page,
    \* horizon the client's resync pass started at, NoPass outside a pass
    \* @type: Int;
    pass,
    \* writers and purges have stopped (for the progress property)
    \* @type: Bool;
    quiet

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

\* One revision stamped on every row of a push (F-06): both live or both tombstones.
WriteSameRev(r1, r2, live) ==
    /\ ~quiet
    /\ SameRevWrites
    /\ r1 < r2
    /\ counter < MaxRev
    /\ counter' = counter + 1
    /\ srv' = [srv EXCEPT ![r1] = [rev |-> counter + 1, live |-> live],
                          ![r2] = [rev |-> counter + 1, live |-> live]]
    /\ UNCHANGED horizon /\ Unchanged_puller

\* One transaction that takes count revisions, one after the other. last maps each row it
\* wrote to the row's final stamp: the step 1..count of its revision, and whether the row
\* is live. With one or two rows per revision the result is that of as many WriteOne and
\* WriteSameRev steps without a pull step between them, so Next needs WriteCross only.
\* @type: (Int -> { step: Int, live: Bool }, Int) => Bool;
WriteRevs(last, count) ==
    /\ ~quiet
    /\ counter + count <= MaxRev
    /\ counter' = counter + count
    /\ srv' = [r \in Rows |->
                  IF r \in DOMAIN last
                  THEN [rev |-> counter + last[r].step, live |-> last[r].live]
                  ELSE srv[r]]
    /\ UNCHANGED horizon /\ Unchanged_puller

\* One transaction writing two tables with two revisions (F-07).
WriteCross(r1, r2) ==
    /\ TableOf[r1] # TableOf[r2]
    /\ WriteRevs([r \in {r1, r2} |-> [step |-> IF r = r1 THEN 1 ELSE 2, live |-> TRUE]], 2)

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

\* A key below the last key of the horizon's revision. Inside that revision the
\* purge may have removed a tombstone with a higher row id.
\* @type: (<<Int, Int>>) => Bool;
BelowHorizon(key) == KeyLt(key, <<horizon, MaxId>>)

(* A cursor above 0 and below the horizon is stale, unless it belongs to a
   resync pass that started at the current horizon (PassHorizon). A pass at an
   older horizon may have skipped a purged tombstone, so it is stale too. *)
Stale ==
    /\ cursor[1] > 0 /\ BelowHorizon(cursor)
    /\ ~(PassHorizon /\ pass = horizon)

\* Under RC no query reads the snapshot, so keeping it would only add states.
Snapshot == IF Isolation = "RR" THEN srv ELSE snap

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
            /\ snap' = Snapshot
            /\ hi' = counter
            /\ toRead' = Tables
            /\ page' = {}
            /\ pass' = IF cursor[1] = 0 THEN horizon ELSE pass
            /\ UNCHANGED <<cursor, replica>>
    /\ UNCHANGED <<counter, srv, horizon, quiet>>

View == IF Isolation = "RR" THEN snap ELSE srv

\* @type: (Int -> { rev: Int, live: Bool }, Int) => Set(Int);
Eligible(v, t) ==
    {r \in Rows : /\ TableOf[r] = t
                  /\ v[r].rev > 0
                  /\ IF Design = "current"
                     THEN v[r].rev > cursor[1]
                     ELSE KeyLt(cursor, <<v[r].rev, r>>) /\ v[r].rev <= hi}

\* Rows that ORDER BY revision LIMIT 1 may return. The current query orders by
\* revision only, so ties come back in any order.
\* @type: (Int -> { rev: Int, live: Bool }, Int) => Set(Int);
Firsts(v, t) ==
    LET E == Eligible(v, t) IN
    IF Design = "current"
    THEN {r \in E : \A o \in E : v[r].rev <= v[o].rev}
    ELSE {r \in E : \A o \in E : KeyLe(<<v[r].rev, r>>, <<v[o].rev, o>>)}

\* The LIMIT of a table query. A trace spec replaces it with the logged one.
Limit == PageSize
\* Fixed design: the Limit smallest keys, ORDER BY revision, id LIMIT Limit.
\* @type: (Int -> { rev: Int, live: Bool }, Int) => Set(Int);
FirstPage(v, t) ==
    LET E == Eligible(v, t) IN
    {r \in E : Cardinality({o \in E : KeyLt(<<v[o].rev, o>>, <<v[r].rev, r>>)}) < Limit}
\* @type: (Int -> { rev: Int, live: Bool }, Int, Int) => { row: Int, ver: { rev: Int, live: Bool }, table: Int };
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

\* @type: ({ row: Int, ver: { rev: Int, live: Bool }, table: Int }) => <<Int, Int>>;
KeyOf(p) == <<p.ver.rev, p.row>>

\* merge_pull_page: a table that returned Limit rows may have more, so its
\* last key bounds the page. The cut is the smallest such bound.
\* @type: (Int) => Set({ row: Int, ver: { rev: Int, live: Bool }, table: Int });
TableRows(t) == {p \in page : p.table = t}
Filled == {t \in Tables : Paged /\ Cardinality(TableRows(t)) >= Limit}
\* @type: (Int) => <<Int, Int>>;
LastKey(t) == CHOOSE k \in {KeyOf(p) : p \in TableRows(t)} :
                  \A p \in TableRows(t) : KeyLe(KeyOf(p), k)
Cuts == {LastKey(t) : t \in Filled}
Cut == CHOOSE k \in Cuts : \A o \in Cuts : KeyLe(k, o)
\* @type: (Set({ row: Int, ver: { rev: Int, live: Bool }, table: Int })) => Int -> { rev: Int, live: Bool };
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
    /\ pass' = IF BelowHorizon(cursor') THEN pass ELSE NoPass
    /\ pc' = "idle"
    /\ page' = {}
    /\ hi' = 0
    /\ UNCHANGED <<counter, srv, horizon, snap, toRead, quiet>>

(* A pull transaction that fails after its guard, for example on a database
   that goes away mid-pull, rolls back and serves nothing. The client keeps
   its cursor and replica, and the pass it sent. A pull from cursor 0 sent
   none, because a resync or the first pull clears it. Failures stop with the
   writers, so a quiet system still syncs. *)
Abort ==
    /\ ~quiet
    /\ pc = "reading"
    /\ pc' = "idle"
    /\ page' = {}
    /\ toRead' = {}
    /\ pass' = IF cursor[1] = 0 THEN NoPass ELSE pass
    /\ hi' = 0
    /\ UNCHANGED <<counter, srv, horizon, cursor, replica, snap, quiet>>

Next ==
    \/ \E r \in Rows, l \in BOOLEAN : WriteOne(r, l)
    \/ \E r1, r2 \in Rows, l \in BOOLEAN : WriteSameRev(r1, r2, l)
    \/ \E r1, r2 \in Rows : WriteCross(r1, r2)
    \/ \E r \in Rows : Purge(r)
    \/ Erase
    \/ Begin
    \/ \E t \in Tables : ReadTable(t)
    \/ Finish
    \/ Abort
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
    pc = "reading" => (cursor[1] = 0 \/ ~BelowHorizon(cursor) \/ (PassHorizon /\ pass = horizon))


(* Inductive invariant, checked by models/apalache.sh for any trace length at
   the constants of CInit (SyncPull.cfg). *)

\* The constants of SyncPull.cfg.
CInit ==
    /\ Tables = {1, 2}
    /\ Rows = {1, 2, 3}
    /\ MaxRev = 3
    /\ Design = "fixed"
    /\ Isolation = "RC"
    /\ SameRevWrites = TRUE
    /\ Paged = TRUE
    /\ PageSize = 1
    /\ PassHorizon = TRUE

PageEntries == [row : Rows, ver : Ver, table : Tables]
\* @type: (Int) => <<Int, Int>>;
SrvKey(r) == <<srv[r].rev, r>>

TypeInv ==
    /\ TypeOK
    /\ snap \in [Rows -> Ver]
    /\ hi \in 0..MaxRev
    /\ toRead \subseteq Tables
    /\ page \subseteq PageEntries
    /\ \A r \in Rows : srv[r].rev = 0 => ~srv[r].live
    /\ \A r \in Rows : replica[r].rev = 0 => ~replica[r].live

\* Revisions, the horizon and the cursor never pass the counter.
Bounded ==
    /\ \A r \in Rows : srv[r].rev <= counter
    /\ horizon <= counter
    /\ cursor[1] <= counter
    /\ pass # NoPass => pass <= horizon

\* The client holds no row beyond its cursor.
ReplicaBehindCursor ==
    \A r \in Rows : replica[r].rev > 0 => KeyLe(<<replica[r].rev, r>>, cursor)

\* NoLostUpdate also holds while a pull is open.
CursorRowsApplied ==
    \A r \in Rows : (srv[r].rev > 0 /\ KeyLe(SrvKey(r), cursor)) => replica[r] = srv[r]

\* A row purged under a live client copy raised the horizon above the cursor.
PurgedRowsRaiseHorizon ==
    \A r \in Rows : (srv[r] = Absent /\ replica[r].live) => BelowHorizon(cursor)

\* In a pass at the current horizon, a live client row that the server has
\* changed since was written after the pass began.
PassRowsCurrent ==
    (pass # NoPass /\ pass = horizon) =>
        \A r \in Rows : (replica[r].live /\ replica[r] # srv[r]) => srv[r].rev > pass

IdleClean == pc = "idle" => page = {} /\ toRead = {}

\* An open pull: the rows read so far are eligible versions, at most one per
\* row, and every eligible row of a table already read is in the page or
\* after the page's last row of that table.
ReadingWindow ==
    pc = "reading" =>
        /\ horizon <= hi /\ hi <= counter /\ cursor[1] <= hi
        /\ \A r \in Rows : ~(srv[r] = Absent /\ replica[r].live)
        /\ \A p \in page :
            /\ p.table \notin toRead
            /\ TableOf[p.row] = p.table
            /\ p.ver.rev > 0 /\ p.ver.rev <= hi
            /\ KeyLt(cursor, KeyOf(p))
            /\ srv[p.row] = p.ver \/ srv[p.row].rev > hi
        /\ \A p1, p2 \in page : p1.row = p2.row => p1 = p2
        /\ \A t \in Tables : Cardinality(TableRows(t)) <= Limit
        /\ \A r \in Rows :
            (/\ TableOf[r] \notin toRead
             /\ srv[r].rev > 0 /\ srv[r].rev <= hi
             /\ KeyLt(cursor, SrvKey(r)))
            => \/ \E p \in page : p.row = r /\ p.ver = srv[r]
               \/ /\ Cardinality(TableRows(TableOf[r])) >= Limit
                  /\ \A p \in TableRows(TableOf[r]) : KeyLt(KeyOf(p), SrvKey(r))

IndInv ==
    /\ TypeInv
    /\ Bounded
    /\ ReplicaBehindCursor
    /\ CursorRowsApplied
    /\ PurgedRowsRaiseHorizon
    /\ PassRowsCurrent
    /\ IdleClean
    /\ ReadingWindow
    /\ NoLostUpdate
    /\ NoResurrection
    /\ HorizonSafety

\* Known bad: without PassRowsCurrent the invariant is not inductive, so
\* models/apalache.sh must find a counterexample to induction.
IndInvWeakened ==
    /\ TypeInv
    /\ Bounded
    /\ ReplicaBehindCursor
    /\ CursorRowsApplied
    /\ PurgedRowsRaiseHorizon
    /\ IdleClean
    /\ ReadingWindow
    /\ NoLostUpdate
    /\ NoResurrection
    /\ HorizonSafety

TypedState ==
    /\ counter \in 0..MaxRev
    /\ srv \in [Rows -> Ver]
    /\ horizon \in 0..MaxRev
    /\ cursor \in (0..MaxRev) \X (0..MaxId)
    /\ replica \in [Rows -> Ver]
    /\ pc \in {"idle", "reading"}
    /\ snap \in [Rows -> Ver]
    /\ hi \in 0..MaxRev
    /\ toRead \in SUBSET Tables
    \* ReadingWindow allows Limit rows per table: with CInit at most two.
    /\ \E e1, e2 \in PageEntries : page \in {{}, {e1}, {e2}, {e1, e2}}
    /\ pass \in {NoPass} \cup 0..MaxRev
    /\ quiet \in BOOLEAN

\* Every typed state that satisfies IndInv.
IndInit == TypedState /\ IndInv
IndInitWeakened == TypedState /\ IndInvWeakened

\* The safety invariants of SyncPull.cfg follow from IndInv.
Safety == TypeOK /\ NoLostUpdate /\ NoResurrection /\ HorizonSafety

\* Apalache must find an IndInit state that violates this, so IndInit is not
\* empty and reaches an open pull with rows read past a cursor in a pass.
IndInitIsEmpty ==
    ~(pc = "reading" /\ page # {} /\ cursor[1] > 0 /\ pass # NoPass /\ toRead # {})

=============================================================================
