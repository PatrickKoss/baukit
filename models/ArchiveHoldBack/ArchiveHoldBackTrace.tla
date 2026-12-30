------------------------ MODULE ArchiveHoldBackTrace ------------------------
(* Trace spec for ArchiveHoldBack, fixed design. Nothing is silent. See README.md. *)
EXTENDS ArchiveHoldBack, Sequences

VARIABLE l

Line(args, state) == [args |-> args, state |-> state]

TraceSchema ==
    [Start |-> Line({}, {}),
     Archive |-> Line({"chain"}, {}),
     Fail |-> Line({"chain"}, {"ends"}),
     NothingDue |-> Line({}, {}),
     NextDay |-> Line({}, {})]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

\* A chain with one failure has to fail every time.
TraceBad ==
    {TraceLog[i].args.chain : i \in {j \in 1..Len(TraceLog) : TraceLog[j].event = "Fail"}}

IsStart == IsEvent("Start") /\ Start

IsArchive ==
    /\ IsEvent("Archive")
    /\ Archive
    /\ Logged(logline.args, "chain", Oldest)

IsFail ==
    /\ IsEvent("Fail")
    /\ Fail
    /\ Logged(logline.args, "chain", Oldest)
    /\ Logged(logline.state, "ends", ~running')

IsNothingDue == IsEvent("NothingDue") /\ NothingDue
IsNextDay == IsEvent("NextDay") /\ NextDay

TraceNext ==
    \/ IsStart
    \/ IsArchive
    \/ IsFail
    \/ IsNothingDue
    \/ IsNextDay

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
=============================================================================
