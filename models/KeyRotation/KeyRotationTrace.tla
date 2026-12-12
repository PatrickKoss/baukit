------------------------- MODULE KeyRotationTrace -------------------------
(* Trace spec for KeyRotation. Each trace line names a step of one instance,
   which is the line's node. Time, the choice of a key inside a writer and the
   lock at the start of a step have no emission point, so they are the silent
   actions between lines. See README.md for the event table. *)
EXTENDS KeyRotation

VARIABLE l

Ring == {"active", "newest", "requested"}

TraceSchema ==
    [Refresh |-> [args |-> {}, state |-> Ring],
     Crash |-> [args |-> {}, state |-> {}],
     StoreRow |-> [args |-> {"key", "row", "stored"}, state |-> Ring],
     RequestRotation |-> [args |-> {}, state |-> Ring],
     CommitPrepare |-> [args |-> {"key"}, state |-> Ring],
     CommitActivate |-> [args |-> {"key"}, state |-> Ring],
     CommitReseal |-> [args |-> {"row"}, state |-> Ring],
     CommitDelete |-> [args |-> {"deleted", "key"}, state |-> Ring]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

StateMatches(e) ==
    /\ Logged(e.state, "active", Active')
    /\ Logged(e.state, "newest", Newest')
    /\ Logged(e.state, "requested", requested')

\* The code reads the key table also when its cache is already current.
IsRefresh ==
    /\ IsEvent("Refresh")
    /\ \/ Refresh(logline.node)
       \/ cache[logline.node] = Snapshot /\ UNCHANGED vars
    /\ StateMatches(logline)

IsCrash ==
    /\ IsEvent("Crash")
    /\ Crash(logline.node)

\* stored is the foreign key's answer.
IsStoreRow ==
    /\ IsEvent("StoreRow")
    /\ chosen[logline.node] = logline.args.key
    /\ Exists(logline.args.key) = logline.args.stored
    /\ StoreRow(logline.node, logline.args.row)
    /\ StateMatches(logline)

IsRequestRotation ==
    /\ IsEvent("RequestRotation")
    /\ RequestRotation
    /\ StateMatches(logline)

IsCommitPrepare ==
    /\ IsEvent("CommitPrepare")
    /\ plan.key = logline.args.key
    /\ CommitPrepare(logline.node)
    /\ StateMatches(logline)

IsCommitActivate ==
    /\ IsEvent("CommitActivate")
    /\ plan.key = logline.args.key
    /\ CommitActivate(logline.node)
    /\ StateMatches(logline)

\* The code commits a batch of rows at once and logs a line for each.
IsCommitReseal ==
    /\ IsEvent("CommitReseal")
    /\ rowKey[logline.args.row] \in 1..(plan.key - 1)
    /\ CommitReseal(logline.node)
    /\ rowKey'[logline.args.row] = plan.key
    /\ StateMatches(logline)

\* deleted is FALSE when the foreign key kept the key.
IsCommitDelete ==
    /\ IsEvent("CommitDelete")
    /\ plan.key = logline.args.key
    /\ CommitDelete(logline.node)
    /\ (keyState'[logline.args.key] = "deleted") = logline.args.deleted
    /\ StateMatches(logline)

TraceNext ==
    \/ Silent(ScheduleRotation)
    \/ \E k \in Versions : Silent(PassWait(k))
    \/ \E i \in Instances : Silent(ChooseKey(i))
    \/ \E i \in Instances : Silent(BeginStep(i))
    \/ IsRefresh
    \/ IsCrash
    \/ IsStoreRow
    \/ IsRequestRotation
    \/ IsCommitPrepare
    \/ IsCommitActivate
    \/ IsCommitReseal
    \/ IsCommitDelete

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
