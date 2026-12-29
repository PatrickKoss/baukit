------------------------- MODULE PendingActionTrace -------------------------
(* Trace spec for PendingAction. One line per question, per step of an approval,
   per job, and per thing that the user or the clock did. A trace has one device,
   and a revoke, an edit or the clock can come between two of its steps. The log
   names the action, the phase after each step and the writes of the day. See
   README.md. *)
EXTENDS PendingAction

VARIABLES l

None == [args |-> {}, state |-> {}]
OfAction == [args |-> {"action"}, state |-> {}]
Phase == [args |-> {}, state |-> {"phase"}]
Used == [args |-> {}, state |-> {"used"}]

TraceSchema ==
    [Ask |-> [args |-> {"grant", "kind"}, state |-> {"action"}],
     DirectCheck |-> None,
     DirectCommit |-> Used,
     Approve |-> OfAction,
     Claim |-> Phase,
     Write |-> Phase,
     Recheck |-> Phase,
     Commit |-> Used,
     Answer |-> None,
     Cancel |-> [args |-> {}, state |-> {"state"}],
     Reject |-> OfAction,
     ClaimSend |-> [args |-> {"action"}, state |-> {"claimed"}],
     RunJob |-> [args |-> {"action", "sent"}, state |-> {}],
     FinishJob |-> OfAction,
     JobCrash |-> OfAction,
     ChangeAskFirst |-> [args |-> {}, state |-> {"asks"}],
     Revoke |-> None,
     Reconnect |-> [args |-> {}, state |-> {"grant"}],
     Edit |-> None,
     Expire |-> OfAction,
     NextDay |-> None,
     Purge |-> OfAction,
     EraseBegin |-> None,
     EraseCommit |-> None]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

IsAsk ==
    /\ IsEvent("Ask")
    /\ Ask(logline.args.grant, logline.args.kind)
    /\ Logged(logline.state, "action", CHOOSE a \in Actions : state[a] = "none" /\ state'[a] = "pending")

IsDirectCheck == IsEvent("DirectCheck") /\ DirectCheck

IsDirectCommit ==
    /\ IsEvent("DirectCommit")
    /\ DirectCommit
    /\ Logged(logline.state, "used", used')

IsApprove == IsEvent("Approve") /\ Approve(logline.node, logline.args.action)

IsClaim ==
    /\ IsEvent("Claim")
    /\ Claim(logline.node)
    /\ Logged(logline.state, "phase", pc'[logline.node])

IsWrite ==
    /\ IsEvent("Write")
    /\ Write(logline.node)
    /\ Logged(logline.state, "phase", pc'[logline.node])

IsRecheck ==
    /\ IsEvent("Recheck")
    /\ Recheck(logline.node)
    /\ Logged(logline.state, "phase", pc'[logline.node])

IsCommit ==
    /\ IsEvent("Commit")
    /\ Commit(logline.node)
    /\ Logged(logline.state, "used", used')

IsAnswer == IsEvent("Answer") /\ Answer(logline.node)

IsCancel ==
    /\ IsEvent("Cancel")
    /\ Cancel(logline.node)
    /\ Logged(logline.state, "state", state'[act[logline.node]])

IsReject == IsEvent("Reject") /\ Reject(logline.args.action)

IsClaimSend ==
    /\ IsEvent("ClaimSend")
    /\ ClaimSend(logline.args.action)
    /\ Logged(logline.state, "claimed", job'[logline.args.action] = "claimed")

IsRunJob == IsEvent("RunJob") /\ RunJob(logline.args.action, logline.args.sent)

IsFinishJob == IsEvent("FinishJob") /\ FinishJob(logline.args.action)

IsJobCrash == IsEvent("JobCrash") /\ JobCrash(logline.args.action)

IsChangeAskFirst ==
    /\ IsEvent("ChangeAskFirst")
    /\ ChangeAskFirst
    /\ Logged(logline.state, "asks", askFirst')

IsRevoke == IsEvent("Revoke") /\ Revoke

IsReconnect ==
    /\ IsEvent("Reconnect")
    /\ Reconnect
    /\ Logged(logline.state, "grant", cur')

IsEdit == IsEvent("Edit") /\ Edit

IsExpire == IsEvent("Expire") /\ Expire(logline.args.action)

IsNextDay == IsEvent("NextDay") /\ NextDay

IsPurge == IsEvent("Purge") /\ Purge(logline.args.action)

IsEraseBegin == IsEvent("EraseBegin") /\ EraseBegin

IsEraseCommit == IsEvent("EraseCommit") /\ EraseCommit

TraceNext ==
    \/ IsAsk
    \/ IsDirectCheck
    \/ IsDirectCommit
    \/ IsApprove
    \/ IsClaim
    \/ IsWrite
    \/ IsRecheck
    \/ IsCommit
    \/ IsAnswer
    \/ IsCancel
    \/ IsReject
    \/ IsClaimSend
    \/ IsRunJob
    \/ IsFinishJob
    \/ IsJobCrash
    \/ IsChangeAskFirst
    \/ IsRevoke
    \/ IsReconnect
    \/ IsEdit
    \/ IsExpire
    \/ IsNextDay
    \/ IsPurge
    \/ IsEraseBegin
    \/ IsEraseCommit

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
=============================================================================
