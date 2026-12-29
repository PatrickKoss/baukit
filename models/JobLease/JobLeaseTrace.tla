---------------------------- MODULE JobLeaseTrace ----------------------------
(* Trace spec for JobLease. Each trace line names a store event; the matching
   model action must fire with the logged worker and attempt, and the logged
   state fields must hold afterwards. A refused write may omit them. Lease
   expiry, a slot abandoning its attempt after a store error, and a claim that
   outlives its timeout or then takes no row have no emission point. A lease
   check changes no row, and the product commits its own results. These are the
   silent actions between lines.
   See README.md for the event table. *)
EXTENDS JobLease

VARIABLE l

Lease == {"claim", "owned", "worker"}
Owned == {"attempt", "locked_by", "status"}
Row == Owned \cup {"cancel_requested"}

TraceSchema ==
    [Claim |-> [args |-> {"attempt", "claim", "worker"}, state |-> Owned \cup {"lease_live"}],
     Complete |-> [args |-> Lease, state |-> {}, optional |-> Owned],
     Fail |-> [args |-> Lease \cup {"retry"}, state |-> {}, optional |-> Owned],
     Release |-> [args |-> Lease \cup {"consumed"}, state |-> {}, optional |-> Owned],
     Cancel |-> [args |-> Lease, state |-> {}, optional |-> Owned],
     Extend |-> [args |-> Lease, state |-> {}, optional |-> Owned],
     RequestCancel |-> [args |-> {}, state |-> Row],
     Sweep |-> [args |-> {}, state |-> Owned],
     Requeue |-> [args |-> {}, state |-> {"attempt", "status"}],
     Enqueue |-> [args |-> {}, state |-> {"attempt", "status"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

\* The slot that holds the logged lease: it belongs to the logged worker and
\* runs the logged claim.
HoldsLease(s, e) ==
    /\ WorkerOf[s] = e.args.worker
    /\ held[s] = e.args.claim

StateMatches(e) ==
    /\ Logged(e.state, "status", status')
    /\ Logged(e.state, "attempt", attempts')
    /\ Logged(e.state, "locked_by", lockedBy')
    /\ Logged(e.state, "cancel_requested", cancelReq')
    /\ Logged(e.state, "lease_live", leaseLive')

\* A write that hit the row logs what it stored.
LeaseWriteMatches(e) ==
    /\ e.args.owned => HasKeys(e.state, Owned)
    /\ StateMatches(e)

IsClaim ==
    /\ IsEvent("Claim")
    /\ \E s \in Slots :
        /\ WorkerOf[s] = logline.args.worker
        /\ Claim(s) \/ LateClaim(s)
        /\ attempts' = logline.args.attempt
        /\ claims' = logline.args.claim
    /\ StateMatches(logline)

\* owned is the store's answer: the owned-lease predicate matched one row.
IsComplete ==
    /\ IsEvent("Complete")
    /\ \/ \E s \in Slots :
           /\ HoldsLease(s, logline)
           /\ CompleteOwns(s) = logline.args.owned
           /\ Complete(s)
       \/ /\ detached = [worker |-> logline.args.worker, number |-> logline.args.claim]
          /\ (RowOwned(detached.worker, detached.number) /\ ~cancelReq) = logline.args.owned
          /\ CompleteDetached
    /\ LeaseWriteMatches(logline)

IsFail ==
    /\ IsEvent("Fail")
    /\ \E s \in Slots :
        /\ HoldsLease(s, logline)
        /\ FailOwns(s, logline.args.retry) = logline.args.owned
        /\ Fail(s, logline.args.retry)
    /\ LeaseWriteMatches(logline)

\* consumed says that the attempt counts: a deferral past the limit of the runner.
IsRelease ==
    /\ IsEvent("Release")
    /\ \E s \in Slots :
        /\ HoldsLease(s, logline)
        /\ ReleaseOwns(s) = logline.args.owned
        /\ Release(s, logline.args.consumed)
    /\ LeaseWriteMatches(logline)

IsCancel ==
    /\ IsEvent("Cancel")
    /\ \E s \in Slots :
        /\ HoldsLease(s, logline)
        /\ Owns(s) = logline.args.owned
        /\ Cancel(s)
    /\ LeaseWriteMatches(logline)

IsExtend ==
    /\ IsEvent("Extend")
    /\ \E s \in Slots :
        /\ HoldsLease(s, logline)
        /\ Owns(s) = logline.args.owned
        /\ Extend(s)
    /\ LeaseWriteMatches(logline)

IsRequestCancel ==
    /\ IsEvent("RequestCancel")
    /\ RequestCancel
    /\ StateMatches(logline)

\* The row's insert. trace-check.sh splits a test's trace by args.job
\* (JobLeaseTrace.project), so each part is one row from its first line.
IsEnqueue ==
    /\ IsEvent("Enqueue")
    /\ l = 1
    /\ UNCHANGED vars
    /\ StateMatches(logline)

IsRequeue ==
    /\ IsEvent("Requeue")
    /\ Requeue
    /\ StateMatches(logline)

IsSweep ==
    /\ IsEvent("Sweep")
    /\ Sweep
    /\ StateMatches(logline)

TraceNext ==
    \/ Silent(Expire)
    \/ \E s \in Slots :
        \/ Silent(Check(s)) \/ Silent(CommitResult(s)) \/ Silent(CheckWithoutLock(s))
        \/ Silent(Abandon(s)) \/ Silent(StopWaiting(s)) \/ Silent(LateClaimEmpty(s))
    \/ IsClaim
    \/ IsComplete
    \/ IsFail
    \/ IsRelease
    \/ IsCancel
    \/ IsExtend
    \/ IsRequestCancel
    \/ IsSweep
    \/ IsRequeue
    \/ IsEnqueue

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
