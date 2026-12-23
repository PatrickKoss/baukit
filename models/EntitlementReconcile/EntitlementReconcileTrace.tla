---------------------- MODULE EntitlementReconcileTrace ----------------------
(* Trace spec for EntitlementReconcile, fixed design. One line per hub change,
   clock tick, answer and cache write of one subject. Nothing is silent.
   rev and tier are the answer for Pull and Prepare, and the stored row
   afterwards for every other line. clock is the time of the asking process.
   See README.md. *)
EXTENDS EntitlementReconcile

VARIABLES l

Row == {"rev", "tier"}

TraceSchema ==
    [HubChange |-> [args |-> {"tier"}, state |-> {"rev"}],
     Activity |-> [args |-> {}, state |-> {"active"}],
     Erase |-> [args |-> {}, state |-> {}],
     Tick |-> [args |-> {}, state |-> {"now"}],
     CachedRead |-> [args |-> {"request"}, state |-> Row],
     Pull |-> [args |-> {"request", "clock"}, state |-> {"tier"}, optional |-> {"rev"}],
     Store |-> [args |-> {"request"}, state |-> Row],
     Abandon |-> [args |-> {"request"}, state |-> {}],
     Prepare |-> [args |-> {"delivery", "event", "clock"}, state |-> {"tier"}, optional |-> {"rev"}],
     AbandonEvent |-> [args |-> {"delivery"}, state |-> {}],
     Apply |-> [args |-> {"delivery", "event", "outcome"}, state |-> Row],
     Duplicate |-> [args |-> {"event"}, state |-> Row]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

Matches(entitlement) ==
    /\ Logged(logline.state, "rev", entitlement.rev)
    /\ Logged(logline.state, "tier", IF entitlement.until < 0 THEN "contested" ELSE entitlement.tier)

\* The hub's free answer has no revision.
MatchesAnswer(entitlement) ==
    /\ logline.state.tier # "free" => HasKeys(logline.state, {"rev"})
    /\ Matches(entitlement)

IsHubChange ==
    /\ IsEvent("HubChange")
    /\ HubChange(logline.args.tier)
    /\ Logged(logline.state, "rev", Len(hub'))

IsActivity ==
    /\ IsEvent("Activity")
    /\ Activity
    /\ Logged(logline.state, "active", active')

IsErase ==
    /\ IsEvent("Erase")
    /\ Erase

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
    /\ logline.args.clock <= now
    /\ Pull(logline.args.request, logline.args.clock)
    /\ MatchesAnswer(call'[logline.args.request].got)

IsStore ==
    /\ IsEvent("Store")
    /\ Store(logline.args.request)
    /\ Matches(cache')

IsAbandon ==
    /\ IsEvent("Abandon")
    /\ Abandon(logline.args.request)

IsPrepare ==
    /\ IsEvent("Prepare")
    /\ Prepare(logline.args.delivery, logline.args.event, logline.args.clock)
    /\ MatchesAnswer(call'[logline.args.delivery].got)

IsAbandonEvent ==
    /\ IsEvent("AbandonEvent")
    /\ Abandon(logline.args.delivery)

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
    \/ IsActivity
    \/ IsErase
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
