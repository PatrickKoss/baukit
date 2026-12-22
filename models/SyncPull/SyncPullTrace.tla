---------------------------- MODULE SyncPullTrace ----------------------------
(* Trace spec for SyncPull, fixed design. Each line is one committed write, a
   purged tombstone, or one step of a pull; the matching model action must
   fire with the logged rows, and the logged state must hold afterwards.
   Nothing is silent. Rows are numbered in id order, and a row's table is its
   parity (TraceTableOf). The isolation level is chosen per pull on Begin, so
   View is replaced by TraceView. See README.md. *)
EXTENDS SyncPull, Naturals

VARIABLES l, iso, lim

TraceSchema ==
    [WriteOne |-> [args |-> {"live", "row", "table"}, state |-> {"counter"}],
     WriteSameRev |-> [args |-> {"row1", "row2", "table1", "table2"}, state |-> {"counter"}],
     Purge |-> [args |-> {"row"}, state |-> {}, optional |-> {"horizon"}],
     Erase |-> [args |-> {}, state |-> {"counter", "horizon"}],
     Begin |-> [args |-> {"isolation", "resync"}, state |-> {}, optional |-> {"hi"}],
     ReadTable |-> [args |-> {"limit", "rows", "table"}, state |-> {}],
     ReadRow |-> [args |-> {"row", "table"}, state |-> {"live", "rev"}],
     Finish |-> [args |-> {"drained"}, state |-> {"cursor_rev", "pass"},
                optional |-> {"cursor_row"}],
     Abort |-> [args |-> {}, state |-> {}]]

INSTANCE BaukitTrace WITH traceVars <- <<vars, iso, lim>>, Schema <- TraceSchema

ASSUME TraceSchemaValid

\* Row numbers a trace may use. TLC evaluates a constant replaced by a
\* definition at every use, so the bound is a literal, not the largest row the
\* trace names; the test keeps its row numbers below it.
RowBound == 512
TraceRows == 1..RowBound
TraceMaxId == RowBound

\* The test numbers row ids 2n + t - 1 for a row of table t, so a row's
\* table is its parity and row numbers still follow id order.
TraceTableOf == [r \in TraceRows |-> (r % 2) + 1]

\* The tables the trace names in a write or a read. A table the trace never
\* names never had a row, so the client pulls exactly these.
TableArgs == {"table", "table1", "table2"}
TraceTables ==
    UNION {{TraceLog[i].args[k] : k \in TableArgs \cap DOMAIN TraceLog[i].args} :
           i \in 1..Len(TraceLog)}

TraceView == IF iso = "RR" THEN snap ELSE srv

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
    /\ UNCHANGED <<iso, lim>>

IsWriteSameRev ==
    /\ IsEvent("WriteSameRev")
    /\ TableOf[logline.args.row1] = logline.args.table1
    /\ TableOf[logline.args.row2] = logline.args.table2
    /\ WriteSameRev(logline.args.row1, logline.args.row2, TRUE)
    /\ Logged(logline.state, "counter", counter')
    /\ UNCHANGED <<iso, lim>>

IsPurge ==
    /\ IsEvent("Purge")
    /\ Purge(logline.args.row)
    /\ Logged(logline.state, "horizon", horizon')
    /\ UNCHANGED <<iso, lim>>

IsErase ==
    /\ IsEvent("Erase")
    /\ Erase
    /\ Logged(logline.state, "counter", counter')
    /\ Logged(logline.state, "horizon", horizon')
    /\ UNCHANGED <<iso, lim>>

\* resync is the guard's answer: the pull stays idle and starts over.
IsBegin ==
    /\ IsEvent("Begin")
    /\ iso' = logline.args.isolation
    /\ Begin
    /\ (pc' = "idle") = logline.args.resync
    /\ logline.args.resync \/ HasKeys(logline.state, {"hi"})
    /\ Logged(logline.state, "hi", hi')
    /\ UNCHANGED lim

\* The query returned rows rows; a ReadRow line follows for each.
IsReadTable ==
    /\ IsEvent("ReadTable")
    /\ logline.args.limit \in Nat \ {0}
    /\ ReadTable(logline.args.table)
    /\ Cardinality({p \in page' : p.table = logline.args.table}) = logline.args.rows
    /\ lim' = logline.args.limit
    /\ UNCHANGED iso

\* One row the last query returned, at the logged version. No model step.
IsReadRow ==
    /\ IsEvent("ReadRow")
    /\ pc = "reading"
    /\ \E p \in page :
           /\ p.row = logline.args.row
           /\ p.table = logline.args.table
           /\ Logged(logline.state, "rev", p.ver.rev)
           /\ Logged(logline.state, "live", p.ver.live)
    /\ UNCHANGED <<vars, iso, lim>>

\* A drained page stores (hi, the id past every row); the trace logs it as
\* drained, because no row number stands for Uuid::max. pass is the
\* horizonRevision the page returned, NoPass for none.
IsFinish ==
    /\ IsEvent("Finish")
    /\ Finish
    /\ Logged(logline.state, "cursor_rev", cursor'[1])
    /\ Logged(logline.state, "pass", pass')
    /\ IF logline.args.drained
       THEN cursor'[2] = MaxId
       ELSE /\ HasKeys(logline.state, {"cursor_row"})
            /\ Logged(logline.state, "cursor_row", cursor'[2])
    /\ UNCHANGED <<iso, lim>>

\* The pull failed after its Begin and served nothing.
IsAbort ==
    /\ IsEvent("Abort")
    /\ Abort
    /\ UNCHANGED <<iso, lim>>

TraceNext ==
    \/ IsWriteOne
    \/ IsWriteSameRev
    \/ IsPurge
    \/ IsErase
    \/ IsBegin
    \/ IsReadTable
    \/ IsReadRow
    \/ IsFinish
    \/ IsAbort

TraceInit == Init /\ iso = "RC" /\ lim = 1 /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, iso, lim, l>>
==============================================================================
