----------------------------- MODULE SendOnceTrace -----------------------------
(* Trace spec for SendOnce, fixed design. Each line is one answer of the claim
   store or the provider; held says whether the key has a claim afterwards, and
   ticket whether the owner has a pending ticket. guarded says whether the claim store
   checks devices.
   Nothing is silent. See README.md. *)
EXTENDS SendOnce

VARIABLES l

TraceSchema ==
    [Claim |-> [args |-> {"worker", "guarded"}, state |-> {"won", "held"}],
     SendAccepted |-> [args |-> {"worker"}, state |-> {"accepted"}],
     Record |-> [args |-> {"worker"}, state |-> {"ticket"}],
     SendRefused |-> [args |-> {"worker"}, state |-> {"accepted"}],
     Release |-> [args |-> {"worker", "answered"}, state |-> {"held"}],
     Crash |-> [args |-> {"worker"}, state |-> {}],
     EndDay |-> [args |-> {}, state |-> {}],
     Purge |-> [args |-> {}, state |-> {"held"}],
     Erase |-> [args |-> {}, state |-> {"held", "ticket"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

IsClaim ==
    /\ IsEvent("Claim")
    /\ ClaimWith(logline.args.worker, logline.args.guarded)
    /\ Logged(logline.state, "won", claims' # claims)
    /\ Logged(logline.state, "held", held' # 0)

IsSendAccepted ==
    /\ IsEvent("SendAccepted")
    /\ SendAccepted(logline.args.worker)
    /\ Logged(logline.state, "accepted", accepted')

IsRecord ==
    /\ IsEvent("Record")
    /\ Record(logline.args.worker)
    /\ Logged(logline.state, "ticket", ticket')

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

IsErase ==
    /\ IsEvent("Erase")
    /\ Erase
    /\ Logged(logline.state, "held", held' # 0)
    /\ Logged(logline.state, "ticket", ticket')

TraceNext ==
    \/ IsClaim
    \/ IsSendAccepted
    \/ IsRecord
    \/ IsSendRefused
    \/ IsRelease
    \/ IsCrash
    \/ IsEndDay
    \/ IsPurge
    \/ IsErase

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
