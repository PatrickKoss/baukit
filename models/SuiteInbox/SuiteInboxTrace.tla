--------------------------- MODULE SuiteInboxTrace ---------------------------
(* Trace spec for SuiteInbox. Each line is a hub send, the receipt pre-read,
   the receipt transaction, a cancelled request, or one purged receipt. The
   hub logs Send; PostgresPlatformInbox logs the rest. Events and Workers are
   the ones the trace names, and an event's revision is the one its Send
   logged (TraceRevOf replaces RevOf). Nothing is silent. See README.md. *)
EXTENDS SuiteInbox

VARIABLES l

TraceSchema ==
    [Send |-> [args |-> {"w", "e", "rev", "body"}, state |-> {}],
     PreRead |-> [args |-> {"w"}, state |-> {"outcome"}],
     Commit |-> [args |-> {"w"}, state |-> {"outcome"}, optional |-> {"stateRev", "effect"}],
     Cancel |-> [args |-> {"w"}, state |-> {}],
     Purge |-> [args |-> {"e"}, state |-> {}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

\* The values of args key k across the trace.
ArgValues(k) == {TraceLog[i].args[k] : i \in {j \in 1..Len(TraceLog) : k \in DOMAIN TraceLog[j].args}}

TraceEvents == ArgValues("e")
TraceWorkers == ArgValues("w")

\* An event's revision is the one its first Send logged; every Send of an
\* event must log the same one.
SendsOf(e) == {i \in 1..Len(TraceLog) : TraceLog[i].event = "Send" /\ TraceLog[i].args.e = e}
TraceRevOf == [e \in TraceEvents |->
    IF SendsOf(e) = {} THEN 0
    ELSE TraceLog[CHOOSE i \in SendsOf(e) : \A j \in SendsOf(e) : i <= j].args.rev]

ASSUME \A i \in 1..Len(TraceLog) :
    TraceLog[i].event = "Send" => TraceLog[i].args.rev = TraceRevOf[TraceLog[i].args.e]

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
