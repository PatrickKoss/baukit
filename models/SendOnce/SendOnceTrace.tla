----------------------------- MODULE SendOnceTrace -----------------------------
(* Trace spec for SendOnce, fixed design. Each line is one answer of the claim
   store or the provider; held says whether the key has a claim afterwards.
   Nothing is silent. See README.md. *)
EXTENDS SendOnce

VARIABLES l

TraceSchema ==
    [Claim |-> [args |-> {"worker"}, state |-> {"won", "held"}],
     SendAccepted |-> [args |-> {"worker"}, state |-> {"accepted"}],
     SendRefused |-> [args |-> {"worker"}, state |-> {"accepted"}],
     Release |-> [args |-> {"worker", "answered"}, state |-> {"held"}],
     Crash |-> [args |-> {"worker"}, state |-> {}],
     EndDay |-> [args |-> {}, state |-> {}],
     Purge |-> [args |-> {}, state |-> {"held"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

IsClaim ==
    /\ IsEvent("Claim")
    /\ Claim(logline.args.worker)
    /\ Logged(logline.state, "won", claims' # claims)
    /\ Logged(logline.state, "held", held' # 0)

IsSendAccepted ==
    /\ IsEvent("SendAccepted")
    /\ SendAccepted(logline.args.worker)
    /\ Logged(logline.state, "accepted", accepted')

IsSendRefused ==
    /\ IsEvent("SendRefused")
    /\ SendRefused(logline.args.worker)
    /\ Logged(logline.state, "accepted", accepted')

IsRelease ==
    /\ IsEvent("Release")
    /\ Release(logline.args.worker, logline.args.answered)
    /\ Logged(logline.state, "held", held' # 0)

IsCrash ==
    /\ IsEvent("Crash")
    /\ Crash(logline.args.worker)

IsEndDay ==
    /\ IsEvent("EndDay")
    /\ EndDay

IsPurge ==
    /\ IsEvent("Purge")
    /\ Purge
    /\ Logged(logline.state, "held", held' # 0)

TraceNext ==
    \/ IsClaim
    \/ IsSendAccepted
    \/ IsSendRefused
    \/ IsRelease
    \/ IsCrash
    \/ IsEndDay
    \/ IsPurge

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
