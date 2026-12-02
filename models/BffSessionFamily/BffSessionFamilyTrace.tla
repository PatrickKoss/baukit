------------------------ MODULE BffSessionFamilyTrace ------------------------
(* Trace spec for BffSessionFamily, fixed design with response loss. Each
   refresh logs its steps in order: Begin, then Replay, or IdpRefresh followed
   by CommitStore when the IdP rotated. The logged state is what the driver
   observed in the store and at the IdP, and the service leaves out what it
   cannot observe (idpCur, delivered). Nothing is silent. See README.md. *)
EXTENDS BffSessionFamily

VARIABLES l

TraceSchema ==
    [Begin |-> [args |-> {"tab"}, state |-> {"cookie", "nrows"}],
     Replay |-> [args |-> {"tab"}, state |-> {"access", "loggedOut"}],
     IdpRefresh |-> [args |-> {"tab"}, state |-> {"idpCur", "loggedOut"}],
     CommitStore |-> [args |-> {"tab"}, state |-> {"nrows", "cookie", "delivered"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

\* cookie: the row the request presented. The service logs it because it
\* cannot see whether the browser kept the previous response's cookie.
IsBegin ==
    /\ IsEvent("Begin")
    /\ Begin(logline.args.tab)
    /\ Logged(logline.state, "cookie", cookie)
    /\ Logged(logline.state, "nrows", nrows)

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

\* delivered is logged only by a test that plays the browser. Without it
\* either outcome may follow, and the next Begin's cookie tells them apart.
IsCommitStore ==
    /\ IsEvent("CommitStore")
    /\ \E delivered \in BOOLEAN :
        /\ Logged(logline.state, "delivered", delivered)
        /\ CommitStore(logline.args.tab, delivered)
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
