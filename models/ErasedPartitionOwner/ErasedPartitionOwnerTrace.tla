---------------------- MODULE ErasedPartitionOwnerTrace ----------------------
(* Trace spec for ErasedPartitionOwner, fixed design. A property test in
   typescript/packages/data-contracts plays the server and the identity
   provider and gives their answers to ScopedPersistenceLifecycle in random
   order, closes the open partition or ends the app without closing it.
   TakeConfirm, TakeConfirmElsewhere, TakeRefusal, EndBeforeRefusal, TakeNamedRefusal, Close and Restart log what the
   code left in the registry; the other lines are steps of the test's server. Nothing is silent. *)
EXTENDS ErasedPartitionOwner

VARIABLE l

TraceSchema ==
    [Tick |-> [args |-> {}, state |-> {"now"}],
     SignIn |-> [args |-> {}, state |-> {"tokens"}],
     Renew |-> [args |-> {"session"}, state |-> {"tokens"}],
     Ask |-> [args |-> {"token"}, state |-> {"live"}],
     EraseOnServer |-> [args |-> {}, state |-> {"live"}],
     TakeConfirm |-> [args |-> {"profile", "token"}, state |-> {"owners", "refused"}],
     TakeConfirmElsewhere |-> [args |-> {"profile", "token"}, state |-> {"owners", "refused"}],
     TakeRefusal |-> [args |-> {"token"}, state |-> {"owners", "refused"}],
     EndBeforeRefusal |-> [args |-> {"token"}, state |-> {"owners", "refused"}],
     TakeNamedRefusal |-> [args |-> {"token"}, state |-> {"owners", "refused"}],
     Close |-> [args |-> {}, state |-> {"owners", "refused"}],
     Restart |-> [args |-> {}, state |-> {"owners", "refused"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

Token(n) == CHOOSE t \in tokens : t.id = n

\* The numbers of the tokens recorded for each profile's partition, 0 without one.
RegistryMatches ==
    /\ logline.state.owners = [p \in 1..created |-> owner'[p].id]
    /\ logline.state.refused = [p \in 1..created |-> refused'[p].id]

IsTick ==
    /\ IsEvent("Tick")
    /\ Tick
    /\ Logged(logline.state, "now", now')

IsSignIn ==
    /\ IsEvent("SignIn")
    /\ SignIn
    /\ Logged(logline.state, "tokens", Cardinality(tokens'))

IsRenew ==
    /\ IsEvent("Renew")
    /\ Renew(logline.args.session)
    /\ Logged(logline.state, "tokens", Cardinality(tokens'))

IsAsk ==
    /\ IsEvent("Ask")
    /\ Ask(Token(logline.args.token))
    /\ Logged(logline.state, "live", live')

IsEraseOnServer ==
    /\ IsEvent("EraseOnServer")
    /\ EraseOnServer
    /\ Logged(logline.state, "live", live')

IsTakeConfirm ==
    /\ IsEvent("TakeConfirm")
    /\ \E c \in confirms :
        /\ c.profile = logline.args.profile
        /\ c.token.id = logline.args.token
        /\ TakeConfirm(c)
    /\ RegistryMatches

IsTakeConfirmElsewhere ==
    /\ IsEvent("TakeConfirmElsewhere")
    /\ \E c \in confirms :
        /\ c.profile = logline.args.profile
        /\ c.token.id = logline.args.token
        /\ TakeConfirmElsewhere(c)
    /\ RegistryMatches

IsTakeRefusal ==
    /\ IsEvent("TakeRefusal")
    /\ \E t \in refusals : t.id = logline.args.token /\ TakeRefusal(t)
    /\ RegistryMatches

IsEndBeforeRefusal ==
    /\ IsEvent("EndBeforeRefusal")
    /\ \E t \in refusals : t.id = logline.args.token /\ EndBeforeRefusal(t)
    /\ RegistryMatches

IsTakeNamedRefusal ==
    /\ IsEvent("TakeNamedRefusal")
    /\ \E t \in refusals : t.id = logline.args.token /\ TakeNamedRefusal(t)
    /\ RegistryMatches

IsClose ==
    /\ IsEvent("Close")
    /\ Close
    /\ RegistryMatches

IsRestart ==
    /\ IsEvent("Restart")
    /\ Restart
    /\ RegistryMatches

TraceNext ==
    \/ IsTick
    \/ IsSignIn
    \/ IsRenew
    \/ IsAsk
    \/ IsEraseOnServer
    \/ IsTakeConfirm
    \/ IsTakeConfirmElsewhere
    \/ IsTakeRefusal
    \/ IsEndBeforeRefusal
    \/ IsTakeNamedRefusal
    \/ IsClose
    \/ IsRestart

TraceInit == Init /\ TraceCursorInit
TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
