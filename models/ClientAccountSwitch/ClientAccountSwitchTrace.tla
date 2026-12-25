---------------------- MODULE ClientAccountSwitchTrace ----------------------
(* Trace spec for ClientAccountSwitch, fixed design, written by the C-02
   lifecycle test in typescript/packages/data-contracts. The test drives
   ScopedPersistenceLifecycle alone, so sign-ins, sign-outs, requests and
   server-side erasure are silent here: each may fire only when the next line
   needs it. Lines are the settled lifecycle operations.
   The account switch test in typescript/packages/auth-native writes the other
   lines: sessions, service calls and deletions, with nothing of the lifecycle.
   A wait that ends without a call is silent there.
   The account switch test in typescript/packages/api-runtime writes the
   sessions and the requests, with nothing of the other two. See README.md. *)
EXTENDS ClientAccountSwitch

VARIABLES l

TraceSchema ==
    [Deliver |-> [args |-> {"op", "subject"}, state |-> {"active"}],
     Respond |-> [args |-> {"subject"}, state |-> {}],
     EraseLocalDelete |-> [args |-> {"subject"}, state |-> {}],
     SignedIn |-> [args |-> {"subject"}, state |-> {}],
     SignedOut |-> [args |-> {"subject"}, state |-> {}],
     ServiceStart |-> [args |-> {"service", "subject"}, state |-> {}],
     ServiceCall |-> [args |-> {"service", "op", "user", "token"}, state |-> {}],
     ServiceDone |-> [args |-> {"service"}, state |-> {"user"}],
     ServiceEnd |-> [args |-> {"service", "subject"}, state |-> {}],
     RequestStarted |-> [args |-> {"request", "subject"}, state |-> {}],
     RequestSent |-> [args |-> {"request", "token"}, state |-> {}],
     RequestServed |-> [args |-> {"request"}, state |-> {}],
     RequestUnavailable |-> [args |-> {"request"}, state |-> {}],
     RecoveryAsked |-> [args |-> {"request"}, state |-> {}],
     SubjectShown |-> [args |-> {"subject"}, state |-> {}],
     SubjectHidden |-> [args |-> {}, state |-> {}],
     RequestDenied |-> [args |-> {"request"}, state |-> {}],
     RequestFailed |-> [args |-> {"request"}, state |-> {}],
     RequestRefused |-> [args |-> {"request"}, state |-> {}],
     ProfileDeleted |-> [args |-> {"subject", "token"}, state |-> {}],
     Settled |-> [args |-> {}, state |-> {"store", "push", "analytics"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

Next1(e) == l \in 1..Len(TraceLog) /\ logline.event = e

\* A select publishes the partition of the subject it names, or nothing when it
\* failed or a later operation replaced it. The others name no subject and
\* publish nothing.
DeliverFitsOperation ==
    LET subject == logline.args.subject
        published == logline.state.active
    IN  IF logline.args.op = "select"
        THEN subject \in Subjects /\ published \in {None, subject}
        ELSE /\ logline.args.op \in {"clear", "expire"}
             /\ subject = None /\ published = None

\* selectSubject, clear or handleSessionExpired settled; active is the
\* subject of the partition it published, or "none".
IsDeliver ==
    /\ IsEvent("Deliver")
    /\ DeliverFitsOperation
    /\ Deliver
    /\ Logged(logline.state, "active", active')

\* A sign-out broadcast that repeats the signed-out state the tab already
\* shows, such as clear() with nobody signed in, changes nothing.
IsDeliverSignedOut ==
    /\ IsEvent("Deliver")
    /\ DeliverFitsOperation
    /\ token = None /\ active = None /\ ~pending
    /\ Logged(logline.state, "active", None)
    /\ UNCHANGED vars

\* handleProfileErased(subject) settled after it blocked the lifecycle.
IsRespond ==
    /\ IsEvent("Respond")
    /\ inflight.subj = logline.args.subject
    /\ serverErased[logline.args.subject]
    /\ Respond

\* eraseActivePartition settled after deleting subject's partition.
IsEraseLocalDelete ==
    /\ IsEvent("EraseLocalDelete")
    /\ erasingMem = logline.args.subject
    /\ EraseLocalDelete

\* The tab applies a sign-in or sign-out from another tab.
SilentSession ==
    /\ Next1("Deliver")
    /\ Silent((\E s \in Subjects : SignIn(s)) \/ SignOut)

\* A request with the signalled subject's token, which the server erased.
SilentRequest ==
    /\ Next1("Respond")
    /\ LET s == logline.args.subject IN
       Silent(\/ token # s /\ SignIn(s)
              \/ token = s /\ Request
              \/ inflight.subj = s /\ EraseServerElsewhere(s))

\* This tab's erasure flow before the local delete.
SilentErase ==
    /\ Next1("EraseLocalDelete")
    /\ Silent(EraseStart \/ EraseServerCall)

LifecycleNext ==
    \/ IsDeliver
    \/ IsDeliverSignedOut
    \/ IsRespond
    \/ IsEraseLocalDelete
    \/ SilentSession
    \/ SilentRequest
    \/ SilentErase

\* A login finished, or the session ended. SignedOut names the account that
\* asked for it.
IsSignedIn ==
    /\ IsEvent("SignedIn")
    /\ SignIn(logline.args.subject)

IsSignedOut ==
    /\ IsEvent("SignedOut")
    /\ token = logline.args.subject
    /\ SignOut

\* The server erased the profile of the token's account for subject.
IsProfileDeleted ==
    /\ IsEvent("ProfileDeleted")
    /\ erasingMem = logline.args.subject
    /\ token = logline.args.token
    /\ EraseServerCall

\* The steps around the server call that this test does not log.
SilentDeletion ==
    /\ Next1("ProfileDeleted")
    /\ Silent(Deliver \/ EraseStart \/ EraseLocalDelete)

AccountNext ==
    \/ IsSignedIn
    \/ IsSignedOut
    \/ IsProfileDeleted
    \/ SilentDeletion

IsServiceStart ==
    /\ IsEvent("ServiceStart")
    /\ token = logline.args.subject
    /\ Start(logline.args.service)

\* The call arrived at the service. Only push calls carry an access token.
IsServiceCall ==
    /\ IsEvent("ServiceCall")
    /\ LET v == logline.args.service IN
       \E i \in 1..Len(calls[v]) :
           LET c == calls[v][i] IN
           /\ c.op = logline.args.op
           /\ logline.args.user = IF c.op = "set" THEN c.subj ELSE None
           /\ logline.args.token = IF v = "push" THEN c.subj ELSE None
           /\ Send(v, i)

IsServiceDone ==
    /\ IsEvent("ServiceDone")
    /\ LET v == logline.args.service IN
       /\ \E i \in 1..Len(calls[v]) : Finish(v, i)
       /\ Logged(logline.state, "user", user'[v])

IsServiceEnd ==
    /\ IsEvent("ServiceEnd")
    /\ LET v == logline.args.service IN
       \E a \in started[v] : a.subj = logline.args.subject /\ End(v, a)

\* The test finished every wait, so nothing is open any more.
IsSettled ==
    /\ IsEvent("Settled")
    /\ \A v \in Services : Settled(v) /\ Logged(logline.state, v, user[v])
    /\ UNCHANGED vars

\* A wait ends without a call. These steps depend only on the session and
\* their own service, so they are taken before a line about one of the two.
SilentService ==
    /\ l \in 1..Len(TraceLog)
    /\ \E v \in Services :
        /\ \/ logline.event \in {"SignedIn", "SignedOut", "Settled"}
           \/ "service" \in DOMAIN logline.args /\ logline.args.service = v
        /\ Silent(Drop(v) \/ \E a \in starting[v] : Prepare(v, a) \/ Refuse(v, a))

ServiceTraceNext ==
    \/ IsServiceStart
    \/ IsServiceCall
    \/ IsServiceDone
    \/ IsServiceEnd
    \/ IsSettled
    \/ SilentService

IsRequestStarted ==
    /\ IsEvent("RequestStarted")
    /\ token = logline.args.subject
    /\ BeginRequest(logline.args.request)

IsSubjectShown ==
    /\ IsEvent("SubjectShown")
    /\ token = logline.args.subject
    /\ ShowSubject

IsSubjectHidden ==
    /\ IsEvent("SubjectHidden")
    /\ HideSubject

\* The request arrived at the server with the token of this account.
IsRequestSent ==
    /\ IsEvent("RequestSent")
    /\ req[logline.args.request].carries = logline.args.token
    /\ SendRequest(logline.args.request)

IsRequestServed ==
    /\ IsEvent("RequestServed")
    /\ ServeRequest(logline.args.request)

IsRequestDenied ==
    /\ IsEvent("RequestDenied")
    /\ DenyRequest(logline.args.request)

IsRequestUnavailable ==
    /\ IsEvent("RequestUnavailable")
    /\ RetryRequest(logline.args.request)

\* The runtime called onUnauthorized for the request.
IsRecoveryAsked ==
    /\ IsEvent("RecoveryAsked")
    /\ RecoverRequest(logline.args.request)

\* The caller got the 401, or account_changed.
IsRequestFailed ==
    /\ IsEvent("RequestFailed")
    /\ FailRequest(logline.args.request)

IsRequestRefused ==
    /\ IsEvent("RequestRefused")
    /\ RefuseRequest(logline.args.request)

\* The steps on the device before a request leaves it or its caller gets an error.
SilentRequestStep ==
    /\ l \in 1..Len(TraceLog)
    /\ LET r == logline.args.request IN
       \/ /\ logline.event \in {"RequestSent", "RequestFailed", "RequestRefused"}
          /\ Silent(ReplayRequest(r) \/ ReplayRenewed(r))
       \/ /\ logline.event = "RequestSent"
          /\ Silent(TakeToken(r))

RequestTraceNext ==
    \/ IsRequestStarted
    \/ IsRequestSent
    \/ IsRequestServed
    \/ IsRequestDenied
    \/ IsRequestUnavailable
    \/ IsRecoveryAsked
    \/ IsSubjectShown
    \/ IsSubjectHidden
    \/ IsRequestFailed
    \/ IsRequestRefused
    \/ SilentRequestStep

TraceNext ==
    \/ LifecycleNext /\ UNCHANGED <<Following, Asked>>
    \/ AccountNext /\ UNCHANGED <<Following, Asked>>
    \/ ServiceTraceNext
    \/ RequestTraceNext

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
