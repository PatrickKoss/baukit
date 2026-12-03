---------------------- MODULE ClientAccountSwitchTrace ----------------------
(* Trace spec for ClientAccountSwitch, fixed design, written by the C-02
   lifecycle test in typescript/packages/data-contracts. The test drives
   ScopedPersistenceLifecycle alone, so sign-ins, sign-outs, requests and
   server-side erasure are silent here: each may fire only when the next line
   needs it. Lines are the settled lifecycle operations. See README.md. *)
EXTENDS ClientAccountSwitch

VARIABLES l

TraceSchema ==
    [Deliver |-> [args |-> {"op"}, state |-> {"active"}],
     Respond |-> [args |-> {"subject"}, state |-> {}],
     EraseLocalDelete |-> [args |-> {"subject"}, state |-> {}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

Next1(e) == l \in 1..Len(TraceLog) /\ logline.event = e

\* selectSubject, clear or handleSessionExpired settled; active is the
\* subject of the partition it published, or "none".
IsDeliver ==
    /\ IsEvent("Deliver")
    /\ Deliver
    /\ Logged(logline.state, "active", active')

\* A sign-out broadcast that repeats the signed-out state the tab already
\* shows, such as clear() with nobody signed in, changes nothing.
IsDeliverSignedOut ==
    /\ IsEvent("Deliver")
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

TraceNext ==
    \/ IsDeliver
    \/ IsDeliverSignedOut
    \/ IsRespond
    \/ IsEraseLocalDelete
    \/ SilentSession
    \/ SilentRequest
    \/ SilentErase

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
