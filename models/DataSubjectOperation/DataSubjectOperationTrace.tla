--------------------- MODULE DataSubjectOperationTrace ---------------------
(* Trace spec for DataSubjectOperation. One line per call to the job store, the
   handler, the provider's handler and the purge. state is what the database
   holds after the line: the status of the operation, of its job, the person's
   records and the login. An attempt that lost its lease logs Fail. Silent is
   only the read at the start of an attempt's transaction. See README.md. *)
EXTENDS DataSubjectOperation

VARIABLES l

Stored == {"op", "job", "records", "identity"}
OfWorker == [args |-> {"worker"}, state |-> Stored]
OfNobody == [args |-> {}, state |-> Stored]

TraceSchema ==
    [Accept |-> [args |-> {"login"}, state |-> Stored],
     Claim |-> OfWorker,
     Commit |-> OfWorker,
     Fail |-> OfWorker,
     LeaseExpires |-> OfNobody,
     EndExpiredJob |-> OfNobody,
     Cancel |-> OfNobody,
     DeadlinePasses |-> OfNobody,
     Purge |-> OfNobody,
     Provider |-> [args |-> {"result"}, state |-> Stored]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

StateMatches ==
    /\ Logged(logline.state, "op", op')
    /\ Logged(logline.state, "job", IF job'.status \in {"done", "deleted"} THEN "none" ELSE job'.status)
    /\ Logged(logline.state, "records", records')
    /\ Logged(logline.state, "identity", identity')

IsAccept ==
    /\ IsEvent("Accept")
    /\ l = 1
    /\ logline.args.login = login
    /\ UNCHANGED vars

IsClaim == IsEvent("Claim") /\ Claim(logline.args.worker)

SilentBegin ==
    /\ l <= Len(TraceLog)
    /\ logline.event = "Commit"
    /\ Silent(Begin(logline.args.worker))

IsCommit == IsEvent("Commit") /\ Commit(logline.args.worker)

IsFail == IsEvent("Fail") /\ Fail(logline.args.worker)

IsLeaseExpires == IsEvent("LeaseExpires") /\ LeaseExpires

IsEndExpiredJob == IsEvent("EndExpiredJob") /\ EndExpiredJob

IsCancel == IsEvent("Cancel") /\ Cancel

IsDeadlinePasses == IsEvent("DeadlinePasses") /\ DeadlinePasses

IsPurge == IsEvent("Purge") /\ Purge

IsProvider == IsEvent("Provider") /\ Provider(logline.args.result)

TraceNext ==
    \/ SilentBegin
    \/ /\ \/ IsAccept
          \/ IsClaim
          \/ IsCommit
          \/ IsFail
          \/ IsLeaseExpires
          \/ IsEndExpiredJob
          \/ IsCancel
          \/ IsDeadlinePasses
          \/ IsPurge
          \/ IsProvider
       /\ StateMatches

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
=============================================================================
