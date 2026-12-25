------------------------ MODULE BffSessionFamilyTrace ------------------------
(* Trace spec for BffSessionFamily, fixed design with response loss. Each
   refresh logs its steps in order: Begin, then Replay, or IdpRefresh or
   RecoverHead followed by CommitStore when the IdP rotated. A failed commit
   logs StoreFailed in between. A refresh that waits for another one logs
   Begin and BackOff, and LookAgain before what it does then. GiveWay follows
   when its cookie cannot rotate any more. GraceLapse comes
   before the Replay, RecoverHead or Logout that found the grace passed. The
   logged state is what the driver observed in the store and at the IdP, and
   the service leaves out what it cannot observe (idpCur, delivered). Nothing is silent. See README.md. *)
EXTENDS BffSessionFamily

VARIABLES l

TraceSchema ==
    [Begin |-> [args |-> {"tab"}, state |-> {"cookie", "nrows"}],
     BackOff |-> [args |-> {"tab"}, state |-> {}],
     LookAgain |-> [args |-> {"tab"}, state |-> {}],
     GiveWay |-> [args |-> {"tab"}, state |-> {}],
     Replay |-> [args |-> {"tab"}, state |-> {"access", "loggedOut"}],
     IdpRefresh |-> [args |-> {"tab"}, state |-> {"loggedOut"}, optional |-> {"idpCur"}],
     CommitStore |-> [args |-> {"tab"}, state |-> {"nrows"}, optional |-> {"cookie", "delivered"}],
     StoreFailed |-> [args |-> {"tab"}, state |-> {}],
     StoreAbandoned |-> [args |-> {"tab"}, state |-> {}],
     RecoverHead |-> [args |-> {"tab"}, state |-> {"loggedOut"}, optional |-> {"idpCur"}],
     GraceLapse |-> [args |-> {"row"}, state |-> {}],
     Logout |-> [args |-> {"tab"}, state |-> {"cookie", "gone", "revoked"}],
     SignIn |-> [args |-> {"tab"}, state |-> {"cookie", "revoked"}],
     Purge |-> [args |-> {}, state |-> {"gone"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

\* cookie: the row the request presented. The service logs it because it
\* cannot see whether the browser kept the previous response's cookie.
\* A tab outside Tabs is the service's overflow sentinel: every tab was in use.
IsBegin ==
    /\ IsEvent("Begin")
    /\ LoggedIn(logline.args, "tab", Tabs)
    /\ Begin(logline.args.tab)
    /\ Logged(logline.state, "cookie", cookie)
    /\ Logged(logline.state, "nrows", nrows)

\* Logged at the first wait only. More polls that find the reservation change
\* nothing in the model.
IsBackOff ==
    /\ IsEvent("BackOff")
    /\ BackOff(logline.args.tab)

IsLookAgain ==
    /\ IsEvent("LookAgain")
    /\ LookAgain(logline.args.tab)

IsGiveWay ==
    /\ IsEvent("GiveWay")
    /\ GiveWay(logline.args.tab)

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
        /\ Chosen(logline.state, "delivered", delivered)
        /\ CommitStore(logline.args.tab, delivered)
    /\ Logged(logline.state, "nrows", nrows')
    /\ Logged(logline.state, "cookie", cookie')

\* The commit failed, and the refresh gave its locks back. A CommitStore or a
\* StoreAbandoned of the same tab follows, with the lines of other tabs between.
IsStoreFailed ==
    /\ IsEvent("StoreFailed")
    /\ StoreFailed(logline.args.tab)

IsStoreAbandoned ==
    /\ IsEvent("StoreAbandoned")
    /\ StoreAbandoned(logline.args.tab)

IsRecoverHead ==
    /\ IsEvent("RecoverHead")
    /\ RecoverHead(logline.args.tab)
    /\ Logged(logline.state, "idpCur", idpCur')
    /\ Logged(logline.state, "loggedOut", loggedOut')

\* The service logs a lapse when a replay finds the successor's grace passed.
IsGraceLapse ==
    /\ IsEvent("GraceLapse")
    /\ logline.args.row \in Rows
    /\ GraceLapse(logline.args.row)

\* cookie: the row the request presented. The browser presents the cookie it
\* has, and whoever copied an older one presents that.
IsLogout ==
    /\ IsEvent("Logout")
    /\ LoggedIn(logline.args, "tab", Tabs)
    /\ pc[logline.args.tab] = "idle"
    /\ \E inCap \in BOOLEAN :
       \/ /\ Chosen(logline.state, "cookie", cookie)
          /\ Logout(logline.args.tab, inCap)
       \/ /\ "cookie" \in DOMAIN logline.state
          /\ CopiedCookieLogout(logline.state.cookie, inCap)
    /\ Logged(logline.state, "gone", gone')
    /\ Logged(logline.state, "revoked", famRevoked')

IsSignIn ==
    /\ IsEvent("SignIn")
    /\ LoggedIn(logline.args, "tab", Tabs)
    /\ Logged(logline.state, "cookie", cookie)
    /\ SignIn(logline.args.tab)
    /\ Logged(logline.state, "revoked", famRevoked')

IsPurge ==
    /\ IsEvent("Purge")
    /\ Purge
    /\ Logged(logline.state, "gone", gone')

TraceNext ==
    \/ Served(IsBegin)
    \/ Served(IsBackOff)
    \/ Served(IsLookAgain)
    \/ Served(IsGiveWay)
    \/ Served(IsReplay)
    \/ Served(IsIdpRefresh)
    \/ Served(IsCommitStore)
    \/ Served(IsStoreFailed)
    \/ Served(IsStoreAbandoned)
    \/ Served(IsRecoverHead)
    \/ Served(IsGraceLapse)
    \/ Served(IsLogout)
    \/ Served(IsSignIn)
    \/ Served(IsPurge)

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
