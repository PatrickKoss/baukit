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

Lease == {"attempt", "owned", "worker"}
Owned == {"attempt", "locked_by", "status"}
Row == Owned \cup {"cancel_requested"}

TraceSchema ==
    [Claim |-> [args |-> {"attempt", "worker"}, state |-> Owned \cup {"lease_live"}],
     Complete |-> [args |-> Lease, state |-> {}, optional |-> Owned],
     Fail |-> [args |-> Lease \cup {"retry"}, state |-> {}, optional |-> Owned],
     Cancel |-> [args |-> Lease, state |-> {}, optional |-> Owned],
     Extend |-> [args |-> Lease, state |-> {}, optional |-> Owned],
     RequestCancel |-> [args |-> {}, state |-> Row],
     Sweep |-> [args |-> {}, state |-> Owned],
     Enqueue |-> [args |-> {}, state |-> {"attempt", "status"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

\* The slot that holds the logged lease: it belongs to the logged worker and
\* runs the logged attempt.
HoldsLease(s, e) ==
    /\ WorkerOf[s] = e.args.worker
    /\ held[s] = e.args.attempt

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
    /\ StateMatches(logline)

\* owned is the store's answer: the owned-lease predicate matched one row.
IsComplete ==
    /\ IsEvent("Complete")
    /\ \E s \in Slots :
        /\ HoldsLease(s, logline)
        /\ CompleteOwns(s) = logline.args.owned
        /\ Complete(s)
    /\ LeaseWriteMatches(logline)

IsFail ==
    /\ IsEvent("Fail")
    /\ \E s \in Slots :
        /\ HoldsLease(s, logline)
        /\ FailOwns(s, logline.args.retry) = logline.args.owned
        /\ Fail(s, logline.args.retry)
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
    \/ IsCancel
    \/ IsExtend
    \/ IsRequestCancel
    \/ IsSweep
    \/ IsEnqueue

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
