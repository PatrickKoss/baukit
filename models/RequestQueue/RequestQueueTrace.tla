-------------------------- MODULE RequestQueueTrace --------------------------
(* Trace spec for RequestQueue, fixed design. A property test in
   typescript/packages/sync-client runs two real queues over one stored request.
   The lock logs TakeTurn and EndRun. The storage logs each change of the
   request with the state it left. The test's network and server log what
   happens to a request, and its clock logs Expire. Nothing is silent. *)
EXTENDS RequestQueue

VARIABLES
    called,     \* sends that the app got to carry out
    l

TraceSchema ==
    [TakeTurn |-> [args |-> {"tab"}, state |-> {}],
     EndRun |-> [args |-> {"tab"}, state |-> {}],
     Send |-> [args |-> {"send", "tab"}, state |-> {"key", "state"}],
     CallSend |-> [args |-> {"key", "tab"}, state |-> {}],
     NeverLeft |-> [args |-> {"tab"}, state |-> {"key", "state"}],
     HearOk |-> [args |-> {"tab"}, state |-> {"key", "state"}],
     HearRefusal |-> [args |-> {"tab"}, state |-> {"key", "state"}],
     HearRefusalOfRepeat |-> [args |-> {"tab"}, state |-> {}],
     HearExpired |-> [args |-> {"tab"}, state |-> {}],
     Ask |-> [args |-> {"said", "tab"}, state |-> {"key", "state"}, optional |-> {"cause"}],
     Withdraw |-> [args |-> {}, state |-> {"key", "state"}],
     Expire |-> [args |-> {"key"}, state |-> {}],
     Commit |-> [args |-> {"send"}, state |-> {"effects"}],
     Refuse |-> [args |-> {"send"}, state |-> {}],
     SayExpired |-> [args |-> {"send"}, state |-> {}],
     Lose |-> [args |-> {"send"}, state |-> {}],
     Forget |-> [args |-> {"key"}, state |-> {}]]

INSTANCE BaukitTrace WITH traceVars <- <<vars, called>>, Schema <- TraceSchema

ASSUME TraceSchemaValid

tab == logline.args.tab

StoredMatches ==
    /\ Logged(logline.state, "state", state')
    /\ Logged(logline.state, "key", key')

IsTakeTurn == IsEvent("TakeTurn") /\ TakeTurn(tab) /\ UNCHANGED called

IsEndRun == IsEvent("EndRun") /\ EndRun(tab) /\ UNCHANGED called

\* The mark. The model takes the mark and the call of the app as one step.
IsSend ==
    /\ IsEvent("Send")
    /\ Send(tab)
    /\ Logged(logline.args, "send", sends')
    /\ StoredMatches
    /\ UNCHANGED called

\* The app gets a marked request once, with the stored key.
IsCallSend ==
    /\ IsEvent("CallSend")
    /\ doing[tab] # "nothing"
    /\ sent[tab] \notin called
    /\ called' = called \cup {sent[tab]}
    /\ Logged(logline.args, "key", carries[sent[tab]])
    /\ UNCHANGED vars

IsNeverLeft == IsEvent("NeverLeft") /\ NeverLeft(tab) /\ StoredMatches /\ UNCHANGED called

IsHearOk == IsEvent("HearOk") /\ HearOk(tab) /\ StoredMatches /\ UNCHANGED called

IsHearRefusal ==
    /\ IsEvent("HearRefusal")
    /\ HearRefusal(tab)
    /\ StoredMatches
    /\ UNCHANGED called

\* The queue stores nothing before it knows the answer to its question, so
\* the line has no state. The Ask line after it has one.
IsHearRefusalOfRepeat ==
    /\ IsEvent("HearRefusalOfRepeat")
    /\ doing[tab] = "repeat"
    /\ HearRefusal(tab)
    /\ UNCHANGED called

IsHearExpired ==
    /\ IsEvent("HearExpired")
    /\ HearExpired(tab)
    /\ UNCHANGED called

StoredCause == IF cause' = "late" THEN "too-late" ELSE cause'

IsAsk ==
    /\ IsEvent("Ask")
    /\ Ask(tab)
    /\ Logged(logline.args, "said", IsApplied)
    /\ StoredMatches
    /\ logline.state.state = "unknown" => HasKeys(logline.state, {"cause"})
    /\ Logged(logline.state, "cause", StoredCause)
    /\ UNCHANGED called

IsWithdraw == IsEvent("Withdraw") /\ Withdraw /\ StoredMatches /\ UNCHANGED called

IsExpire ==
    /\ IsEvent("Expire")
    /\ Expire
    /\ Logged(logline.args, "key", key)
    /\ UNCHANGED called

IsCommit ==
    /\ IsEvent("Commit")
    /\ Commit(logline.args.send)
    /\ Logged(logline.state, "effects", effects')
    /\ UNCHANGED called

IsRefuse == IsEvent("Refuse") /\ Refuse(logline.args.send) /\ UNCHANGED called

IsSayExpired == IsEvent("SayExpired") /\ SayExpired(logline.args.send) /\ UNCHANGED called

IsLose == IsEvent("Lose") /\ Lose(logline.args.send) /\ UNCHANGED called

IsForget == IsEvent("Forget") /\ Forget(logline.args.key) /\ UNCHANGED called

TraceNext ==
    \/ IsTakeTurn
    \/ IsEndRun
    \/ IsSend
    \/ IsCallSend
    \/ IsNeverLeft
    \/ IsHearOk
    \/ IsHearRefusal
    \/ IsHearRefusalOfRepeat
    \/ IsHearExpired
    \/ IsAsk
    \/ IsWithdraw
    \/ IsExpire
    \/ IsCommit
    \/ IsRefuse
    \/ IsSayExpired
    \/ IsLose
    \/ IsForget

TraceInit == Init /\ called = {} /\ TraceCursorInit
TraceSpec == TraceInit /\ [][TraceNext]_<<vars, called, l>>
=============================================================================
