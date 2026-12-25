---------------------- MODULE ErasedPartitionOwnerTrace ----------------------
(* Trace spec for ErasedPartitionOwner, fixed design. A property test in
   typescript/packages/data-contracts plays the server and the identity
   provider and gives their answers to ScopedPersistenceLifecycle in random
   order. TakeConfirm and TakeRefusal log what the code left in the registry;
   the other lines are steps of the test's server. Nothing is silent. *)
EXTENDS ErasedPartitionOwner

VARIABLE l

TraceSchema ==
    [Tick |-> [args |-> {}, state |-> {"now"}],
     SignIn |-> [args |-> {}, state |-> {"tokens"}],
     Renew |-> [args |-> {"session"}, state |-> {"tokens"}],
     Ask |-> [args |-> {"token"}, state |-> {"live"}],
     EraseOnServer |-> [args |-> {}, state |-> {"live"}],
     TakeConfirm |-> [args |-> {"profile", "token"}, state |-> {"owners"}],
     TakeRefusal |-> [args |-> {"token"}, state |-> {"owners"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

Token(n) == CHOOSE t \in tokens : t.id = n

\* The number of the token recorded for each profile's partition, 0 without one.
OwnersMatch == logline.state.owners = [p \in 1..created |-> owner'[p].id]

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
    /\ OwnersMatch

IsTakeRefusal ==
    /\ IsEvent("TakeRefusal")
    /\ \E t \in refusals : t.id = logline.args.token /\ TakeRefusal(t)
    /\ OwnersMatch

TraceNext ==
    \/ IsTick
    \/ IsSignIn
    \/ IsRenew
    \/ IsAsk
    \/ IsEraseOnServer
    \/ IsTakeConfirm
    \/ IsTakeRefusal

TraceInit == Init /\ TraceCursorInit
TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
