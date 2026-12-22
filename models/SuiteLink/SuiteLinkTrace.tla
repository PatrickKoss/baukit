---------------------------- MODULE SuiteLinkTrace ----------------------------
(* Trace spec for SuiteLink. Lines are Start, Authorize and each completer's
   CompletePrepare, ExchangeAtA and Persist, with what the driver observed:
   the link id a complete returned ("Li" for the id the first exchange
   carried, "other" for any other id, "none" for an error), the link id each
   exchange carried, and whether A answered with a link. See README.md. *)
EXTENDS SuiteLink

VARIABLES l

TraceSchema ==
    [Start |-> [args |-> {}, state |-> {}],
     Authorize |-> [args |-> {}, state |-> {}],
     CompletePrepare |-> [args |-> {"c"}, state |-> {}, optional |-> {"result"}],
     ExchangeAtA |-> [args |-> {"c"}, state |-> {"link", "ok"}, optional |-> {"delivered"}],
     Persist |-> [args |-> {"c"}, state |-> {"result"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

IsStart == IsEvent("Start") /\ Start

IsAuthorize == IsEvent("Authorize") /\ Authorize

\* result is logged exactly when complete returned without calling A.
IsCompletePrepare ==
    /\ IsEvent("CompletePrepare")
    /\ CompletePrepare(logline.args.c)
    /\ ("result" \in DOMAIN logline.state) = (pc'[logline.args.c] = "done")
    /\ Logged(logline.state, "result", result'[logline.args.c])

\* link: the initiator link id the exchange carried; ok: A answered with a link.
\* Production logs the line at A, which cannot know whether I got the answer, so
\* it has no delivered key and the next line of the completer decides.
IsExchangeAtA ==
    /\ IsEvent("ExchangeAtA")
    /\ \E delivered \in BOOLEAN :
          /\ Logged(logline.state, "delivered", delivered)
          /\ ExchangeAtA(logline.args.c, delivered)
    /\ Logged(logline.state, "link", LinkI)
    /\ Logged(logline.state, "ok", pc'[logline.args.c] # "done")

IsPersist ==
    /\ IsEvent("Persist")
    /\ Persist(logline.args.c)
    /\ Logged(logline.state, "result", result'[logline.args.c])

TraceNext ==
    \/ IsStart
    \/ IsAuthorize
    \/ IsCompletePrepare
    \/ IsExchangeAtA
    \/ IsPersist

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
