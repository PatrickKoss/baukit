---------------------------- MODULE SyncPullTrace ----------------------------
(* Trace spec for SyncPull, fixed design. Each line is one committed write, a
   purged tombstone, or one step of a pull; the matching model action must
   fire with the logged rows, and the logged state must hold afterwards.
   Nothing is silent. Rows are numbered in id order, and a row's table is its
   parity (TraceTableOf). The isolation level is chosen per pull on Begin, so
   View is replaced by TraceView. See README.md. *)
EXTENDS SyncPull, Naturals

VARIABLES l, iso

TraceSchema ==
    [WriteOne |-> [args |-> {"live", "row", "table"}, state |-> {"counter"}],
     WriteSameRev |-> [args |-> {"row1", "row2", "table1", "table2"}, state |-> {"counter"}],
     Purge |-> [args |-> {"row"}, state |-> {"horizon"}],
     Begin |-> [args |-> {"isolation", "resync"}, state |-> {"hi"}],
     ReadTable |-> [args |-> {"row", "table"}, state |-> {"live", "rev"}],
     Finish |-> [args |-> {"drained"}, state |-> {"cursor_rev", "cursor_row", "pass"}]]

INSTANCE BaukitTrace WITH traceVars <- <<vars, iso>>, Schema <- TraceSchema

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

TraceView == IF iso = "RR" THEN snap ELSE srv

IsWriteOne ==
    /\ IsEvent("WriteOne")
    /\ TableOf[logline.args.row] = logline.args.table
    /\ WriteOne(logline.args.row, logline.args.live)
    /\ Logged(logline.state, "counter", counter')
    /\ UNCHANGED iso

IsWriteSameRev ==
    /\ IsEvent("WriteSameRev")
    /\ TableOf[logline.args.row1] = logline.args.table1
    /\ TableOf[logline.args.row2] = logline.args.table2
    /\ WriteSameRev(logline.args.row1, logline.args.row2)
    /\ Logged(logline.state, "counter", counter')
    /\ UNCHANGED iso

IsPurge ==
    /\ IsEvent("Purge")
    /\ Purge(logline.args.row)
    /\ Logged(logline.state, "horizon", horizon')
    /\ UNCHANGED iso

\* resync is the guard's answer: the pull stays idle and starts over.
IsBegin ==
    /\ IsEvent("Begin")
    /\ iso' = logline.args.isolation
    /\ Begin
    /\ (pc' = "idle") = logline.args.resync
    /\ Logged(logline.state, "hi", hi')

\* row 0 is an empty page. Otherwise the query returned that row, at the
\* logged version.
IsReadTable ==
    /\ IsEvent("ReadTable")
    /\ ReadTable(logline.args.table)
    /\ IF logline.args.row = 0
       THEN page' = page
       ELSE \E p \in page' :
                /\ p.row = logline.args.row
                /\ Logged(logline.state, "rev", p.ver.rev)
                /\ Logged(logline.state, "live", p.ver.live)
    /\ UNCHANGED iso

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
       ELSE Logged(logline.state, "cursor_row", cursor'[2])
    /\ UNCHANGED iso

TraceNext ==
    \/ IsWriteOne
    \/ IsWriteSameRev
    \/ IsPurge
    \/ IsBegin
    \/ IsReadTable
    \/ IsFinish

TraceInit == Init /\ iso = "RC" /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, iso, l>>
==============================================================================
