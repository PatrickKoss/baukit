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
     Start |-> Line({"block"}, {}),
     Propose |-> Line({"fresh"}, {"value"}),
     Put |-> Line({"answer"}, {}),
     CheckNext |-> Line({}, {"found"}),
     CheckBlock |-> Line({}, {"closed"}),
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

\* The code names the size of its blocks.
TraceBlockSize ==
    LET starts == {i \in 1..Len(TraceLog) : TraceLog[i].event = "Start"}
    IN  IF starts = {} THEN 1 ELSE TraceLog[CHOOSE i \in starts : TRUE].args.block

d == logline.node
More == l <= Len(TraceLog)
NextIs(events) == More /\ logline.event \in events

\* Halves the range, because TLC has no stack for one step for each number.
RECURSIVE Words(_, _, _)
Words(from, to, first) ==
    IF from = to
    THEN IF claims'[from] = None THEN "" ELSE IF from = first THEN ToString(from) ELSE " " \o ToString(from)
    ELSE LET middle == (from + to) \div 2
         IN  Words(from, middle, first) \o Words(middle + 1, to, first)

StoreMatches ==
    LET taken == {n \in Numbers : claims'[n] # None}
        first == IF taken = {} THEN 0 ELSE CHOOSE n \in taken : \A m \in taken : n <= m
    IN  Logged(logline.state, "claims", Words(1, MaxNumber, first))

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
IsStart == IsEvent("Start") /\ Start(d) /\ Logged(logline.args, "block", BlockSize)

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

IsCheckBlock ==
    /\ IsEvent("CheckBlock")
    /\ CheckBlock(d)
    /\ Logged(logline.state, "closed", Block(row[d].number) \in closed)

IsRecord ==
    /\ IsEvent("Record")
    /\ Record(d)
    /\ Logged(logline.state, "number", row'[d].number)

IsMark ==
    /\ IsEvent("Mark")
    /\ Mark(d) \/ (~logline.args.made /\ pc[d] = "forget" /\ Closable(d) /\ UNCHANGED vars)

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

\* A run that ends anywhere else needs a Crash line.
SilentEnd == NextOf({"Start", "GiveUp"}) /\ (Nothing(d) \/ Retry(d))
SilentRest ==
    /\ NextIs({"Copy", "StopForGood"})
    /\ Nothing("original")
SilentRunEnded == NextOf({"Start"}) /\ d = "original" /\ RunEnded

TraceNext ==
    \/ Silent(SilentLastCall)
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
    \/ IsCheckBlock
    \/ IsRecord
    \/ IsMark
    \/ IsForget
    \/ IsForgotten
    \/ IsClaimed

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
=============================================================================
