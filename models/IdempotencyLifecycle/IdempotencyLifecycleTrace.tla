--------------------- MODULE IdempotencyLifecycleTrace ----------------------
(* Trace spec for IdempotencyLifecycle, the full design with two tabs. The
   property test in typescript/packages/api-runtime writes it: the real key
   store under a slow storage, against a server stand-in. A Mint line comes
   from the key factory, a Hear line right before the store learns the outcome.
   Reads and deletions of the storage, and what the tab takes from it, are
   silent. See README.md. *)
EXTENDS IdempotencyLifecycle

VARIABLES l

TraceSchema ==
    [Mint |-> [args |-> {"key", "tab"}, state |-> {}],
     Warn |-> [args |-> {"tab"}, state |-> {}],
     Send |-> [args |-> {"intent", "key", "send", "tab"}, state |-> {}],
     GiveUp |-> [args |-> {"send"}, state |-> {}],
     Hear |-> [args |-> {"answer", "send"}, state |-> {"intent"}],
     Commit |-> [args |-> {"send"}, state |-> {"receipt"}],
     Replay |-> [args |-> {"send"}, state |-> {"receipt"}],
     Refuse |-> [args |-> {"send"}, state |-> {"receipt"}],
     Reject |-> [args |-> {"send"}, state |-> {}],
     Lose |-> [args |-> {"send"}, state |-> {}],
     Expire |-> [args |-> {"key"}, state |-> {}],
     ClearAnswer |-> [args |-> {"key"}, state |-> {"receipt"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

LoggedReceipt == Logged(logline.state, "receipt", receipt'[sends[logline.args.send].key])

IsMint ==
    /\ IsEvent("Mint")
    /\ Mint(logline.args.tab)
    /\ minted' = logline.args.key

IsWarn == IsEvent("Warn") /\ Warn(logline.args.tab)

IsSend ==
    /\ IsEvent("Send")
    /\ Send(logline.args.tab)
    /\ held[logline.args.tab] = logline.args.key
    /\ intent[logline.args.tab] = logline.args.intent
    /\ Len(sends') = logline.args.send

IsGiveUp == IsEvent("GiveUp") /\ GiveUp(logline.args.send)

IsHear ==
    /\ IsEvent("Hear")
    /\ sends[logline.args.send].answer = logline.args.answer
    /\ Hear(logline.args.send)
    /\ Logged(logline.state, "intent", intent'[sends[logline.args.send].tab])

IsCommit == IsEvent("Commit") /\ Commit(logline.args.send, TRUE) /\ LoggedReceipt

IsReplay == IsEvent("Replay") /\ Replay(logline.args.send) /\ LoggedReceipt

IsRefuse == IsEvent("Refuse") /\ Refuse(logline.args.send) /\ LoggedReceipt

IsReject == IsEvent("Reject") /\ Reject(logline.args.send)

IsLose == IsEvent("Lose") /\ Lose(logline.args.send)

IsExpire == IsEvent("Expire") /\ Expire(logline.args.key)

IsClearAnswer ==
    /\ IsEvent("ClearAnswer")
    /\ ClearAnswer(logline.args.key)
    /\ Logged(logline.state, "receipt", receipt'[logline.args.key])

SilentStep ==
    \/ \E t \in Tabs :
        \/ Look(t)
        \/ TakeStored(t)
        \/ \E k \in deleting[t] : Delete(t, k)

TraceNext ==
    \/ IsMint
    \/ IsWarn
    \/ IsSend
    \/ IsGiveUp
    \/ IsHear
    \/ IsCommit
    \/ IsReplay
    \/ IsRefuse
    \/ IsReject
    \/ IsLose
    \/ IsExpire
    \/ IsClearAnswer
    \/ Silent(SilentStep)

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
=============================================================================
