--------------------------- MODULE JwksFlightTrace ---------------------------
(* Trace spec for JwksFlight, fixed design. Each line is one clock tick, one
   key rotation, one lookup, one caller that goes away, or the end of a fetch.
   Nothing is silent. See README.md. *)
EXTENDS JwksFlight, Naturals

VARIABLES l

TraceSchema ==
    [Tick |-> [args |-> {}, state |-> {"now"}],
     Rotate |-> [args |-> {}, state |-> {"kid"}],
     Answer |-> [args |-> {"kid", "request"}, state |-> {"answer"}],
     Join |-> [args |-> {"kid", "request"}, state |-> {}],
     Lead |-> [args |-> {"kid", "request"}, state |-> {}],
     Cancel |-> [args |-> {"request"}, state |-> {}],
     Finish |-> [args |-> {"kid", "ok"}, state |-> {"answers"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

IsTick ==
    /\ IsEvent("Tick")
    /\ Tick
    /\ Logged(logline.state, "now", now')

IsRotate ==
    /\ IsEvent("Rotate")
    /\ Rotate
    /\ Logged(logline.state, "kid", kid')

\* The lookup returned without a fetch.
IsAnswer ==
    /\ IsEvent("Answer")
    /\ Answer(logline.args.request, logline.args.kid)
    /\ Logged(logline.state, "answer", AnswerNow(logline.args.kid))

\* The lookup waits and the source saw no new fetch.
IsJoin ==
    /\ IsEvent("Join")
    /\ Join(logline.args.request, logline.args.kid)

\* The lookup waits and the source saw one more fetch.
IsLead ==
    /\ IsEvent("Lead")
    /\ Lead(logline.args.request, logline.args.kid)

IsCancel ==
    /\ IsEvent("Cancel")
    /\ Cancel(logline.args.request)

\* The fetch ended and every request that waited for it returned.
IsFinish ==
    /\ IsEvent("Finish")
    /\ Finish(logline.args.ok, logline.args.kid)
    /\ Logged(logline.state, "answers",
              [r \in {q \in Requests : pc[q] # "idle"} |-> Hears(r, logline.args.ok, logline.args.kid)])

TraceNext ==
    \/ IsTick
    \/ IsRotate
    \/ IsAnswer
    \/ IsJoin
    \/ IsLead
    \/ IsCancel
    \/ IsFinish

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
