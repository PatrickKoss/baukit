--------------------------- MODULE SuiteInboxTrace ---------------------------
(* Trace spec for SuiteInbox. Each line is a hub send, the receipt pre-read,
   the receipt transaction, a cancelled request, or one purged receipt. The
   logged outcome and product revision are what the driver observed. Nothing
   is silent. See README.md. *)
EXTENDS SuiteInbox

VARIABLES l

TraceSchema ==
    [Send |-> [args |-> {"w", "e", "body"}, state |-> {}],
     PreRead |-> [args |-> {"w"}, state |-> {"outcome"}],
     Commit |-> [args |-> {"w"}, state |-> {"outcome", "stateRev", "effect"}],
     Cancel |-> [args |-> {"w"}, state |-> {}],
     Purge |-> [args |-> {"e"}, state |-> {}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

\* What a request answered for a stored receipt r.
Answer(w, r) == IF r = job[w].body THEN "duplicate" ELSE "conflict"

IsSend ==
    /\ IsEvent("Send")
    /\ Send(logline.args.w, logline.args.e, logline.args.body)
    /\ UNCHANGED cancels

IsPreRead ==
    /\ IsEvent("PreRead")
    /\ PreRead(logline.args.w)
    /\ UNCHANGED cancels
    /\ LET w == logline.args.w
           r == receipt[job[w].ev]
       IN Logged(logline.state, "outcome", IF r = None THEN "prepared" ELSE Answer(w, r))

IsCommit ==
    /\ IsEvent("Commit")
    /\ Commit(logline.args.w)
    /\ UNCHANGED cancels
    /\ LET w == logline.args.w
           e == job[w].ev
       IN /\ Logged(logline.state, "outcome",
                    IF receipt[e] = None THEN "applied" ELSE Answer(w, receipt[e]))
          /\ Logged(logline.state, "stateRev", stateRev')
          /\ Logged(logline.state, "effect", effects'[e] # effects[e])

IsCancel ==
    /\ IsEvent("Cancel")
    /\ Cancel(logline.args.w)

IsPurge ==
    /\ IsEvent("Purge")
    /\ Purge(logline.args.e)
    /\ UNCHANGED cancels

TraceNext ==
    \/ IsSend
    \/ IsPreRead
    \/ IsCommit
    \/ IsCancel
    \/ IsPurge

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
