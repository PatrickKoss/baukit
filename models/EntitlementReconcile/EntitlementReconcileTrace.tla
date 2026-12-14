---------------------- MODULE EntitlementReconcileTrace ----------------------
(* Trace spec for EntitlementReconcile, fixed design. One line per hub change,
   clock tick, hub answer and cache write of one subject. Nothing is silent.
   rev and tier are the hub's answer for Pull and Prepare, and the stored row
   afterwards for every other line. See README.md. *)
EXTENDS EntitlementReconcile

VARIABLES l

Row == {"rev", "tier"}

TraceSchema ==
    [HubChange |-> [args |-> {"tier"}, state |-> {"rev"}],
     Tick |-> [args |-> {}, state |-> {"now"}],
     CachedRead |-> [args |-> {"request"}, state |-> Row],
     Pull |-> [args |-> {"request"}, state |-> Row],
     Store |-> [args |-> {"request"}, state |-> Row],
     Abandon |-> [args |-> {"request"}, state |-> {}],
     Prepare |-> [args |-> {"delivery", "event"}, state |-> Row],
     AbandonEvent |-> [args |-> {"delivery"}, state |-> {}],
     Apply |-> [args |-> {"delivery", "event", "outcome"}, state |-> Row],
     Duplicate |-> [args |-> {"event"}, state |-> Row]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

Matches(entitlement) ==
    /\ Logged(logline.state, "rev", entitlement.rev)
    /\ Logged(logline.state, "tier", entitlement.tier)

IsHubChange ==
    /\ IsEvent("HubChange")
    /\ HubChange(logline.args.tier)
    /\ Logged(logline.state, "rev", Len(hub'))

IsTick ==
    /\ IsEvent("Tick")
    /\ Tick
    /\ Logged(logline.state, "now", now')

IsCachedRead ==
    /\ IsEvent("CachedRead")
    /\ CachedRead(logline.args.request)
    /\ Matches(cache')

IsPull ==
    /\ IsEvent("Pull")
    /\ Pull(logline.args.request)
    /\ Matches(pull'[logline.args.request])

IsStore ==
    /\ IsEvent("Store")
    /\ Store(logline.args.request)
    /\ Matches(cache')

IsAbandon ==
    /\ IsEvent("Abandon")
    /\ Abandon(logline.args.request)

IsPrepare ==
    /\ IsEvent("Prepare")
    /\ Prepare(logline.args.delivery, logline.args.event)
    /\ Matches(ready'[logline.args.delivery].got)

IsAbandonEvent ==
    /\ IsEvent("AbandonEvent")
    /\ AbandonEvent(logline.args.delivery)

IsApply ==
    /\ IsEvent("Apply")
    /\ Apply(logline.args.delivery, logline.args.event)
    /\ logline.args.outcome = IF logline.args.event \in applied THEN "duplicate" ELSE "applied"
    /\ Matches(cache')

IsDuplicate ==
    /\ IsEvent("Duplicate")
    /\ Duplicate(logline.args.event)
    /\ Matches(cache')

TraceNext ==
    \/ IsHubChange
    \/ IsTick
    \/ IsCachedRead
    \/ IsPull
    \/ IsStore
    \/ IsAbandon
    \/ IsPrepare
    \/ IsAbandonEvent
    \/ IsApply
    \/ IsDuplicate

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
