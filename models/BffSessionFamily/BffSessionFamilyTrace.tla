------------------------ MODULE BffSessionFamilyTrace ------------------------
(* Trace spec for BffSessionFamily, fixed design with response loss. Each
   refresh logs its steps in order: Begin, then Replay, or IdpRefresh followed
   by CommitStore when the IdP rotated. The logged state is what the driver
   observed in the store and at the IdP. Nothing is silent. See README.md. *)
EXTENDS BffSessionFamily

VARIABLES l

TraceSchema ==
    [Begin |-> [args |-> {"tab"}, state |-> {}],
     Replay |-> [args |-> {"tab"}, state |-> {"access", "loggedOut"}],
     IdpRefresh |-> [args |-> {"tab"}, state |-> {"idpCur", "loggedOut"}],
     CommitStore |-> [args |-> {"tab", "delivered"}, state |-> {"nrows", "cookie"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

IsBegin ==
    /\ IsEvent("Begin")
    /\ Begin(logline.args.tab)

\* access: the response carried an access token.
IsReplay ==
    /\ IsEvent("Replay")
    /\ Replay(logline.args.tab)
    /\ Logged(logline.state, "access", ~loggedOut')
    /\ Logged(logline.state, "loggedOut", loggedOut')

IsIdpRefresh ==
    /\ IsEvent("IdpRefresh")
    /\ IdpRefresh(logline.args.tab)
    /\ Logged(logline.state, "idpCur", idpCur')
    /\ Logged(logline.state, "loggedOut", loggedOut')

IsCommitStore ==
    /\ IsEvent("CommitStore")
    /\ CommitStore(logline.args.tab, logline.args.delivered)
    /\ Logged(logline.state, "nrows", nrows')
    /\ Logged(logline.state, "cookie", cookie')

TraceNext ==
    \/ IsBegin
    \/ IsReplay
    \/ IsIdpRefresh
    \/ IsCommitStore

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
