------------------------------ MODULE LeaseTrace ------------------------------
(* Trace spec for Lease, fixed design. Each line is one call on one row, or the
   moment its deadline passes. accepted says whether the store applied the write;
   live and finished are the row after the call. A write that hit no row may leave
   them out. Nothing is silent. See README.md. *)
EXTENDS Lease

VARIABLES l

WriteSchema ==
    [args |-> {"accepted", "worker"}, state |-> {}, optional |-> {"finished", "live"}]

TraceSchema ==
    [Claim |-> [args |-> {"worker"}, state |-> {"won"}, optional |-> {"live"}],
     Expire |-> [args |-> {}, state |-> {"live"}],
     Extend |-> WriteSchema,
     Release |-> WriteSchema,
     Finish |-> WriteSchema]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

LoggedWrite ==
    /\ logline.args.accepted => HasKeys(logline.state, {"finished", "live"})
    /\ Logged(logline.state, "live", live')
    /\ Logged(logline.state, "finished", finishes' > 0)

IsClaim ==
    /\ IsEvent("Claim")
    /\ Claim(logline.args.worker)
    /\ logline.state.won => HasKeys(logline.state, {"live"})
    /\ Logged(logline.state, "won", token' # token)
    /\ Logged(logline.state, "live", live')

IsExpire ==
    /\ IsEvent("Expire")
    /\ Expire
    /\ Logged(logline.state, "live", live')

IsExtend ==
    /\ IsEvent("Extend")
    /\ ExtendWith(logline.args.worker, logline.args.accepted)
    /\ LoggedWrite

IsRelease ==
    /\ IsEvent("Release")
    /\ ReleaseWith(logline.args.worker, logline.args.accepted)
    /\ LoggedWrite

IsFinish ==
    /\ IsEvent("Finish")
    /\ FinishWith(logline.args.worker, logline.args.accepted)
    /\ LoggedWrite

TraceNext ==
    \/ IsClaim
    \/ IsExpire
    \/ IsExtend
    \/ IsRelease
    \/ IsFinish

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
