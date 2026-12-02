------------------------- MODULE MembershipCacheTrace -------------------------
(* Trace spec for MembershipCache, fixed design. Each line is one hub change,
   one event delivery, one clock tick, or one step of a membership request on
   a replica; the matching model action must fire and the logged answer must
   match. One tick is half the cache TTL. Production emission (feature
   trace-validation) does not log the clock, so a tick may be silent. See
   README.md. *)
EXTENDS MembershipCache, Naturals

VARIABLES l

TraceSchema ==
    [Tick |-> [args |-> {}, state |-> {"now"}],
     Remove |-> [args |-> {}, state |-> {}],
     ChangeRole |-> [args |-> {}, state |-> {}],
     DeliverEvent |-> [args |-> {"replica"}, state |-> {}],
     CachedRequest |-> [args |-> {"replica"}, state |-> {"role"}],
     StartRead |-> [args |-> {"replica"}, state |-> {"member", "role"}],
     FinishRead |-> [args |-> {"replica"}, state |-> {"role"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

IsTick ==
    /\ IsEvent("Tick")
    /\ Tick
    /\ Logged(logline.state, "now", now')

IsRemove ==
    /\ IsEvent("Remove")
    /\ Remove

IsChangeRole ==
    /\ IsEvent("ChangeRole")
    /\ ChangeRole

IsDeliverEvent ==
    /\ IsEvent("DeliverEvent")
    /\ DeliverEvent(logline.args.replica)

\* membership() answered from the cache without reading the hub.
IsCachedRequest ==
    /\ IsEvent("CachedRequest")
    /\ CachedRequest(logline.args.replica)
    /\ Logged(logline.state, "role", cRole[logline.args.replica])

\* The hub read started; the state is what the hub answered. A non-member
\* has no role to log.
IsStartRead ==
    /\ IsEvent("StartRead")
    /\ StartRead(logline.args.replica)
    /\ Logged(logline.state, "member", rd'[logline.args.replica].member)
    /\ Logged(logline.state, "role", rd'[logline.args.replica].role)

\* membership() returned. It answers the role only when it stored the entry:
\* a member whose read no eviction overtook. Otherwise "none".
IsFinishRead ==
    /\ IsEvent("FinishRead")
    /\ FinishRead(logline.args.replica)
    /\ LET x == rd[logline.args.replica]
           stored == x.member /\ x.epoch = epoch[logline.args.replica]
       IN Logged(logline.state, "role", IF stored THEN x.role ELSE None)

TraceNext ==
    \/ IsTick
    \/ Silent(Tick)
    \/ IsRemove
    \/ IsChangeRole
    \/ IsDeliverEvent
    \/ IsCachedRequest
    \/ IsStartRead
    \/ IsFinishRead

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
