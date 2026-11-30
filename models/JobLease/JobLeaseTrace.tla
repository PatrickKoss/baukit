---------------------------- MODULE JobLeaseTrace ----------------------------
(* Trace spec for JobLease. Each trace line names a store event; the matching
   model action must fire with the logged worker and attempt, and the logged
   state fields must hold afterwards. Fields the line omits stay free. Lease
   expiry has no emission point, so it is the silent action between lines.
   See README.md for the event table. *)
EXTENDS JobLease

VARIABLES l, ticked

INSTANCE BaukitTrace WITH traceVars <- vars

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

IsClaim ==
    /\ IsEvent("Claim")
    /\ \E s \in Slots :
        /\ WorkerOf[s] = logline.args.worker
        /\ Claim(s)
        /\ attempts' = logline.args.attempt
    /\ StateMatches(logline)

\* owned is the store's answer: the owned-lease predicate matched one row.
IsComplete ==
    /\ IsEvent("Complete")
    /\ \E s \in Slots :
        /\ HoldsLease(s, logline)
        /\ Owns(s) = logline.args.owned
        /\ Complete(s)
    /\ StateMatches(logline)

IsFail ==
    /\ IsEvent("Fail")
    /\ \E s \in Slots :
        /\ HoldsLease(s, logline)
        /\ Owns(s) = logline.args.owned
        /\ Fail(s, logline.args.retry)
    /\ StateMatches(logline)

IsCancel ==
    /\ IsEvent("Cancel")
    /\ \E s \in Slots :
        /\ HoldsLease(s, logline)
        /\ Owns(s) = logline.args.owned
        /\ Cancel(s)
    /\ StateMatches(logline)

IsRequestCancel ==
    /\ IsEvent("RequestCancel")
    /\ RequestCancel
    /\ StateMatches(logline)

IsSweep ==
    /\ IsEvent("Sweep")
    /\ Sweep
    /\ StateMatches(logline)

TraceNext ==
    \/ Silent(Expire)
    \/ IsClaim
    \/ IsComplete
    \/ IsFail
    \/ IsCancel
    \/ IsRequestCancel
    \/ IsSweep

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l, ticked>>
==============================================================================
