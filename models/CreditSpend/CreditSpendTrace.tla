-------------------------- MODULE CreditSpendTrace --------------------------
(* Trace spec for CreditSpend with a fresh key per attempt. The CreateJob line
   names the order the product follows. One line per call to the credit client, job row write, run and expiry. Nothing is silent.
   hold is the hub's status of the reservation after the line. The answer
   "unreached" is a request that failed before the hub saw it, and "lost" one
   whose answer did not arrive. See README.md. *)
EXTENDS CreditSpend

VARIABLES l

TraceSchema ==
    [Reserve |-> [args |-> {"attempt", "key", "answer"}, state |-> {"hold"}],
     CreateJob |-> [args |-> {"attempt", "order"}, state |-> {}],
     RejectJob |-> [args |-> {"attempt"}, state |-> {}],
     Release |-> [args |-> {"attempt", "answer"}, state |-> {"hold"}],
     Settle |-> [args |-> {"attempt", "answer"}, state |-> {"hold"}],
     Run |-> [args |-> {}, state |-> {}],
     Redeliver |-> [args |-> {}, state |-> {}],
     DropJob |-> [args |-> {}, state |-> {}],
     Expire |-> [args |-> {"key"}, state |-> {"hold"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

\* CreditSpendTrace.cfg substitutes it for Order.
TraceOrder ==
    IF \E i \in DOMAIN TraceLog :
        /\ TraceLog[i].event = "CreateJob"
        /\ "order" \in DOMAIN TraceLog[i].args
        /\ TraceLog[i].args.order = "run_first"
    THEN "run_first"
    ELSE "settle_first"

Unreached == logline.args.answer = "unreached" /\ UNCHANGED vars

Heard == logline.args.answer # "lost"

IsReserve ==
    /\ IsEvent("Reserve")
    /\ logline.args.key = KeyOf(logline.args.attempt)
    /\ \/ Unreached
       \/ /\ logline.args.answer \in {"held", "refused", "lost"}
          /\ Reserve(logline.args.attempt, Heard)
          /\ Heard => phase'[logline.args.attempt] = logline.args.answer
    /\ Logged(logline.state, "hold", hold'[logline.args.key])

IsCreateJob ==
    /\ IsEvent("CreateJob")
    /\ logline.args.order = Order
    /\ CreateJob(logline.args.attempt)

IsRejectJob ==
    /\ IsEvent("RejectJob")
    /\ RejectJob(logline.args.attempt)

IsRelease ==
    /\ IsEvent("Release")
    /\ \/ Unreached
       \/ /\ logline.args.answer \in {"released", "expired", "lost"}
          /\ Release(logline.args.attempt, Heard)
          /\ Heard => hold'[KeyOf(logline.args.attempt)] = logline.args.answer
    /\ Logged(logline.state, "hold", hold'[KeyOf(logline.args.attempt)])

IsSettle ==
    /\ IsEvent("Settle")
    /\ logline.args.attempt = job
    /\ \/ Unreached
       \/ /\ logline.args.answer \in {"settled", "expired", "lost"}
          /\ Settle(logline.args.attempt, Heard)
          /\ Heard => hold'[KeyOf(job)] = logline.args.answer
    /\ Logged(logline.state, "hold", hold'[KeyOf(job)])

IsRun == IsEvent("Run") /\ Run

IsRedeliver == IsEvent("Redeliver") /\ Redeliver

IsDropJob == IsEvent("DropJob") /\ DropJob

IsExpire ==
    /\ IsEvent("Expire")
    /\ Expire(logline.args.key)
    /\ Logged(logline.state, "hold", hold'[logline.args.key])

TraceNext ==
    \/ IsReserve
    \/ IsCreateJob
    \/ IsRejectJob
    \/ IsRelease
    \/ IsSettle
    \/ IsRun
    \/ IsRedeliver
    \/ IsDropJob
    \/ IsExpire

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
=============================================================================
