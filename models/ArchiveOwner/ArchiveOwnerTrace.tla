------------------------- MODULE ArchiveOwnerTrace -------------------------
(* Trace spec for ArchiveOwner, fixed design. node is the database, "test" for
   what happens to both. See README.md for the event table. *)
EXTENDS ArchiveOwner, Sequences

VARIABLE l

Line(args, state) == [args |-> args, state |-> state]
Plain == Line({}, {})

TraceSchema ==
    [Copy |-> Line({"waits"}, {"claims"}),
     StopForGood |-> Line({}, {"claims"}),
     Land |-> Line({}, {"claims"}),
     Crash |-> Line({}, {"claims"}),
     BeginSegment |-> Plain,
     PutObject |-> Plain,
     GiveUp |-> Plain,
     Commit |-> Plain,
     Delete |-> Plain,
     Start |-> Plain,
     Propose |-> Line({"fresh"}, {"value"}),
     Put |-> Line({"answer"}, {}),
     CheckNext |-> Line({}, {"found"}),
     CheckLast |-> Line({}, {"found"}),
     Record |-> Line({}, {"number"}),
     Mark |-> Line({"made"}, {}),
     Forget |-> Line({"number"}, {}),
     Forgotten |-> Line({}, {"forgotten"}),
     Claimed |-> Line({}, {"counts"})]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

\* A copy with the same cluster, as in a test, may go on without a wait.
TraceWaits ==
    \A i \in 1..Len(TraceLog) : TraceLog[i].event = "Copy" => TraceLog[i].args.waits

d == logline.node
More == l <= Len(TraceLog)
NextIs(events) == More /\ logline.event \in events

RECURSIVE Text(_, _)
Text(n, sep) ==
    IF n > MaxNumber THEN ""
    ELSE IF claims'[n] = None THEN Text(n + 1, sep)
    ELSE sep \o ToString(n) \o Text(n + 1, " ")

StoreMatches == Logged(logline.state, "claims", Text(1, ""))

IsCopy == IsEvent("Copy") /\ Copy /\ StoreMatches
IsStopForGood == IsEvent("StopForGood") /\ StopForGood /\ StoreMatches
IsLand == IsEvent("Land") /\ (\E put \in flying : Land(put)) /\ StoreMatches

\* A run can also stop before its first claim.
IsCrash ==
    /\ IsEvent("Crash")
    /\ d \in Sides
    /\ Crash(d) \/ (pc[d] \in {"idle", "refused"} /\ UNCHANGED vars)
    /\ StoreMatches

IsBeginSegment == IsEvent("BeginSegment") /\ d = "original" /\ BeginSegment
IsPutObject == IsEvent("PutObject") /\ d = "original" /\ PutObject
IsGiveUp == IsEvent("GiveUp") /\ GiveUp(d)
IsCommit == IsEvent("Commit") /\ Commit(d)
IsDelete == IsEvent("Delete") /\ Delete(d)
IsStart == IsEvent("Start") /\ Start(d)

IsPropose ==
    /\ IsEvent("Propose")
    /\ Propose(d)
    /\ Logged(logline.args, "fresh", row[d].next = None)
    /\ Logged(logline.state, "value", row'[d].next)

Answers(n) ==
    IF flying' # flying THEN {"lost"}
    ELSE IF claims[n] = None THEN {"made", "lost"}
    ELSE {"taken", "lost"}

IsPut ==
    /\ IsEvent("Put")
    /\ Put(d)
    /\ LoggedIn(logline.args, "answer", Answers(row[d].number + 1))

Found(held, own) ==
    IF held = None THEN "nothing" ELSE IF held = own THEN "own" ELSE "other"

IsCheckNext ==
    /\ IsEvent("CheckNext")
    /\ CheckNext(d)
    /\ Logged(logline.state, "found", Found(claims[row[d].number + 1], row[d].next))

IsCheckLast ==
    /\ IsEvent("CheckLast")
    /\ CheckLast(d)
    /\ Logged(logline.state, "found",
        IF row[d].number = 0 THEN IF marker THEN "marker" ELSE "first"
        ELSE Found(claims[row[d].number], row[d].value))

IsRecord ==
    /\ IsEvent("Record")
    /\ Record(d)
    /\ Logged(logline.state, "number", row'[d].number)

IsMark ==
    /\ IsEvent("Mark")
    /\ Mark(d)
    /\ logline.args.made => marker'

IsForget ==
    /\ IsEvent("Forget")
    /\ Forget(d)
    /\ Logged(logline.args, "number", row[d].forgotten + 1)

IsForgotten ==
    /\ IsEvent("Forgotten")
    /\ Forgotten(d)
    /\ Logged(logline.state, "forgotten", row'[d].forgotten)

IsClaimed ==
    /\ IsEvent("Claimed")
    /\ Claimed(d)
    /\ Logged(logline.state, "counts", pc'[d] = "act")

(* The silent steps are allowed only where the next line can need them. *)

NextOf(events) == NextIs(events) /\ d \in Sides

\* The call of the store that a run was in when it stopped.
SilentLastCall == NextOf({"Crash"}) /\ (Put(d) \/ Mark(d) \/ Forget(d))

\* The code puts the marker only while it has deleted no claim.
SilentMark ==
    /\ NextOf({"Forget", "Claimed"})
    /\ row[d].forgotten > 0
    /\ Mark(d)
    /\ UNCHANGED marker

\* A run that the store failed ends without a line of its own.
SilentEnd == NextOf({"Start", "GiveUp"}) /\ (Nothing(d) \/ Crash(d) \/ Retry(d))
SilentRest ==
    /\ NextIs({"Copy", "StopForGood"})
    /\ Nothing("original") \/ Crash("original")
SilentRunEnded == NextOf({"Start"}) /\ d = "original" /\ RunEnded

TraceNext ==
    \/ Silent(SilentLastCall)
    \/ Silent(SilentMark)
    \/ Silent(SilentEnd)
    \/ Silent(SilentRest)
    \/ Silent(SilentRunEnded)
    \/ IsCopy
    \/ IsStopForGood
    \/ IsLand
    \/ IsCrash
    \/ IsBeginSegment
    \/ IsPutObject
    \/ IsGiveUp
    \/ IsCommit
    \/ IsDelete
    \/ IsStart
    \/ IsPropose
    \/ IsPut
    \/ IsCheckNext
    \/ IsCheckLast
    \/ IsRecord
    \/ IsMark
    \/ IsForget
    \/ IsForgotten
    \/ IsClaimed

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
=============================================================================
