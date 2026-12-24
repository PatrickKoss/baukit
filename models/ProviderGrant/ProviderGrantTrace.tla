------------------------- MODULE ProviderGrantTrace -------------------------
(* Trace spec for ProviderGrant. One line per claim, read, recorded request,
   answer, store and end of a renewal, and per disconnect and connect. Nothing
   is silent. The answer is what the provider did with the request: "granted"
   and "refused" arrived, "granted_lost" did not, and "unreached" never got
   there. See README.md. *)
EXTENDS ProviderGrant

VARIABLES l

TraceSchema ==
    [Claim |-> [args |-> {"run"}, state |-> {}],
     Read |-> [args |-> {"run"}, state |-> {"vault"}],
     Ask |-> [args |-> {"run"}, state |-> {}],
     Answer |-> [args |-> {"run", "token", "answer"}, state |-> {"live"}],
     Store |-> [args |-> {"run"}, state |-> {"vault"}],
     End |-> [args |-> {"run"}, state |-> {}],
     Kill |-> [args |-> {"run"}, state |-> {}],
     Disconnect |-> [args |-> {}, state |-> {"vault"}],
     Connect |-> [args |-> {}, state |-> {"vault"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

IsClaim == IsEvent("Claim") /\ Claim(logline.args.run)

IsRead ==
    /\ IsEvent("Read")
    /\ Read(logline.args.run)
    /\ Logged(logline.state, "vault", vault)

IsAsk == IsEvent("Ask") /\ Ask(logline.args.run)

IsAnswer ==
    /\ IsEvent("Answer")
    /\ logline.args.token = read[logline.args.run]
    /\ CASE logline.args.answer = "granted" -> Grant(logline.args.run, TRUE)
         [] logline.args.answer = "granted_lost" -> Grant(logline.args.run, FALSE)
         [] logline.args.answer = "refused" -> Refuse(logline.args.run, TRUE)
         [] logline.args.answer = "unreached" -> Unreached(logline.args.run)
    /\ Logged(logline.state, "live", live')

IsStore ==
    /\ IsEvent("Store")
    /\ Store(logline.args.run)
    /\ Logged(logline.state, "vault", vault')

IsEnd == IsEvent("End") /\ End(logline.args.run)

IsKill == IsEvent("Kill") /\ Kill(logline.args.run)

IsDisconnect ==
    /\ IsEvent("Disconnect")
    /\ Disconnect
    /\ Logged(logline.state, "vault", vault')

IsConnect ==
    /\ IsEvent("Connect")
    /\ Connect
    /\ Logged(logline.state, "vault", vault')

TraceNext ==
    \/ IsClaim
    \/ IsRead
    \/ IsAsk
    \/ IsAnswer
    \/ IsStore
    \/ IsEnd
    \/ IsKill
    \/ IsDisconnect
    \/ IsConnect

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
=============================================================================
