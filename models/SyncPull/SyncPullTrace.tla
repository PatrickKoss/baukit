---------------------------- MODULE SyncPullTrace ----------------------------
(* Trace spec for SyncPull, fixed design. Each line is one committed write transaction, a
   purged tombstone, or one step of a pull; the matching model action must
   fire with the logged rows, and the logged state must hold afterwards.
   Nothing is silent. Rows are numbered as the trace first sees them, the two rows
   of one revision in id order, and a row's table is its parity (TraceTableOf).
   KeyLt compares two row numbers only at one revision, so no other pair needs
   its id order. The isolation level is chosen per pull on Begin, so
   TraceView and TraceSnapshot replace View and Snapshot. See README.md. *)
EXTENDS SyncPull, Naturals

VARIABLES
    l,
    iso,       \* isolation level of the open pull
    lim,       \* LIMIT of the last table query
    unread     \* rows of the last table query without a ReadRow line yet

pull == <<iso, lim, unread>>

TraceSchema ==
    [WriteOne |-> [args |-> {"live", "row", "table"}, state |-> {"counter"}],
     WriteSameRev |-> [args |-> {"row1", "row2", "table1", "table2"}, state |-> {"counter"}],
     WriteRevs |-> [args |-> {"live", "revs", "rows", "tables"}, state |-> {"counter"}],
     Purge |-> [args |-> {"row"}, state |-> {}, optional |-> {"horizon"}],
     Erase |-> [args |-> {}, state |-> {"counter", "horizon"}],
     Begin |-> [args |-> {"isolation", "resync"}, state |-> {}, optional |-> {"hi"}],
     ReadTable |-> [args |-> {"limit", "rows", "table"}, state |-> {}],
     ReadRow |-> [args |-> {"row", "table"}, state |-> {"live", "rev"}],
     Finish |-> [args |-> {"drained"}, state |-> {"cursor_rev", "pass"},
                optional |-> {"cursor_row"}],
     Abort |-> [args |-> {}, state |-> {}]]

INSTANCE BaukitTrace WITH traceVars <- <<vars, pull>>, Schema <- TraceSchema

ASSUME TraceSchemaValid

\* Row numbers a trace may use. TLC evaluates a constant replaced by a
\* definition at every use, so the bound is a literal, not the largest row the
\* trace names; the test keeps its row numbers below it.
RowBound == 512
TraceRows == 1..RowBound
TraceMaxId == RowBound

\* A row's table is its parity.
TraceTableOf == [r \in TraceRows |-> (r % 2) + 1]

\* The tables the trace names in a write or a read. A table the trace never
\* names never had a row, so the client pulls exactly these.
TableArgs == {"table", "table1", "table2"}
Elements(list) == {list[i] : i \in DOMAIN list}
TablesOf(args) ==
    {args[k] : k \in TableArgs \cap DOMAIN args}
        \cup IF "tables" \in DOMAIN args THEN Elements(args.tables) ELSE {}
TraceTables == UNION {TablesOf(TraceLog[i].args) : i \in 1..Len(TraceLog)}

TraceView == IF iso = "RR" THEN snap ELSE srv
TraceSnapshot == srv

\* A table query logs its LIMIT; the pull's Finish cuts with the last one.
TraceLimit ==
    IF l \in 1..Len(TraceLog) /\ logline.event = "ReadTable"
    THEN logline.args.limit
    ELSE lim

IsWriteOne ==
    /\ IsEvent("WriteOne")
    /\ TableOf[logline.args.row] = logline.args.table
    /\ WriteOne(logline.args.row, logline.args.live)
    /\ Logged(logline.state, "counter", counter')
    /\ UNCHANGED pull

IsWriteSameRev ==
    /\ IsEvent("WriteSameRev")
    /\ TableOf[logline.args.row1] = logline.args.table1
    /\ TableOf[logline.args.row2] = logline.args.table2
    /\ WriteSameRev(logline.args.row1, logline.args.row2, TRUE)
    /\ Logged(logline.state, "counter", counter')
    /\ UNCHANGED pull

\* Entry i of the lists is one stamp, in the order of the transaction. A revision stamps one
\* row, or two live rows in id order, as WriteOne and WriteSameRev do.
StampsInOrder(revs, rows, live) ==
    /\ \A i \in 1..Len(revs) - 1 :
           \/ revs[i] < revs[i + 1]
           \/ revs[i] = revs[i + 1] /\ rows[i] < rows[i + 1] /\ live[i] /\ live[i + 1]
    /\ \A i \in 1..Len(revs) - 2 : revs[i] # revs[i + 2]

LastStamp(rows, r) == CHOOSE i \in DOMAIN rows : rows[i] = r /\ \A j \in i + 1..Len(rows) : rows[j] # r

\* The revisions follow the counter without a gap, and commit together.
IsWriteRevs ==
    /\ IsEvent("WriteRevs")
    /\ LET args == logline.args
           last == [r \in Elements(args.rows) |->
                       LET i == LastStamp(args.rows, r)
                       IN  [step |-> args.revs[i] - counter, live |-> args.live[i]]]
       IN  /\ StampsInOrder(args.revs, args.rows, args.live)
           /\ \A i \in DOMAIN args.rows : TableOf[args.rows[i]] = args.tables[i]
           /\ WriteRevs(last, Cardinality(Elements(args.revs)))
           /\ Elements(args.revs) = counter + 1..counter'
    /\ Logged(logline.state, "counter", counter')
    /\ UNCHANGED pull

IsPurge ==
    /\ IsEvent("Purge")
    /\ Purge(logline.args.row)
    /\ Logged(logline.state, "horizon", horizon')
    /\ UNCHANGED pull

IsErase ==
    /\ IsEvent("Erase")
    /\ Erase
    /\ Logged(logline.state, "counter", counter')
    /\ Logged(logline.state, "horizon", horizon')
    /\ UNCHANGED pull

\* Every row of the last table query has its ReadRow line.
AllRowsNamed == unread = {}

\* resync is the guard's answer: the pull stays idle and starts over.
IsBegin ==
    /\ IsEvent("Begin")
    /\ LoggedIn(logline.args, "isolation", {"RC", "RR"})
    /\ iso' = logline.args.isolation
    /\ Begin
    /\ Logged(logline.args, "resync", pc' = "idle")
    /\ ~logline.args.resync => HasKeys(logline.state, {"hi"})
    /\ Logged(logline.state, "hi", hi')
    /\ UNCHANGED <<lim, unread>>

\* The query returned rows rows; a ReadRow line follows for each.
IsReadTable ==
    /\ IsEvent("ReadTable")
    /\ AllRowsNamed
    /\ logline.args.limit \in Nat \ {0}
    /\ ReadTable(logline.args.table)
    /\ unread' = {p \in page' : p.table = logline.args.table}
    /\ Cardinality(unread') = logline.args.rows
    /\ lim' = logline.args.limit
    /\ UNCHANGED iso

\* The next row of the last query in key order, at the logged version. No model
\* step.
IsReadRow ==
    /\ IsEvent("ReadRow")
    /\ pc = "reading"
    /\ \E p \in unread :
           /\ \A q \in unread : KeyLe(KeyOf(p), KeyOf(q))
           /\ p.row = logline.args.row
           /\ p.table = logline.args.table
           /\ Logged(logline.state, "rev", p.ver.rev)
           /\ Logged(logline.state, "live", p.ver.live)
           /\ unread' = unread \ {p}
    /\ UNCHANGED <<vars, iso, lim>>

\* A drained page stores (hi, the id past every row); the trace logs it as
\* drained, because no row number stands for Uuid::max. pass is the
\* horizonRevision the page returned, NoPass for none.
IsFinish ==
    /\ IsEvent("Finish")
    /\ AllRowsNamed
    /\ Finish
    /\ Logged(logline.state, "cursor_rev", cursor'[1])
    /\ Logged(logline.state, "pass", pass')
    /\ IF logline.args.drained
       THEN cursor'[2] = MaxId
       ELSE /\ HasKeys(logline.state, {"cursor_row"})
            /\ Logged(logline.state, "cursor_row", cursor'[2])
    /\ UNCHANGED pull

\* The pull failed after its Begin and served nothing.
IsAbort ==
    /\ IsEvent("Abort")
    /\ AllRowsNamed
    /\ Abort
    /\ UNCHANGED pull

TraceNext ==
    \/ IsWriteOne
    \/ IsWriteSameRev
    \/ IsWriteRevs
    \/ IsPurge
    \/ IsErase
    \/ IsBegin
    \/ IsReadTable
    \/ IsReadRow
    \/ IsFinish
    \/ IsAbort

TraceInit == Init /\ iso = "RC" /\ lim = 1 /\ unread = {} /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, pull, l>>
==============================================================================
