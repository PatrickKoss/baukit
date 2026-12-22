------------------------- MODULE ErasureSagaTrace --------------------------
(* Trace spec for ErasureSaga, fixed design. Each line is one step of the
   erase request, the inline attempt, the identity-deletion worker, a guarded
   product request, an operator requeue or cancellation, a login or a clock tick, as the driver in
   rust/crates/baukit-erasure/tests/saga_trace.rs observed it on Postgres,
   or the simulation in rust/crates/baukit-sim/tests/erasure_saga.rs ran it.
   Logged state is what the database and the fake IdP held after the step.
   Production emission (feature trace-validation) cannot see the clock or the
   IdP's account: it logs no Tick, so a tick may be silent, and it leaves out
   "authAt" and "account", which Logged then does not check. Every line
   carries args.subject; ErasureSagaTrace.project splits the trace on it and
   removes it before this spec sees a line. See README.md. *)
EXTENDS ErasureSaga, Naturals, Sequences

VARIABLES l

TraceSchema ==
    [Tick |-> [args |-> {}, state |-> {"now"}],
     Login |-> [args |-> {}, state |-> {}, optional |-> {"authAt"}],
     EraseLock |-> [args |-> {}, state |-> {}],
     EraseProduct |-> [args |-> {}, state |-> {}, optional |-> {"deleted"}],
     EraseCommit |-> [args |-> {}, state |-> {"op", "job"}, optional |-> {"rows"}],
     EraseCrash |-> [args |-> {}, state |-> {"rows"}],
     Inline |-> [args |-> {"answer"}, state |-> {"op", "job"}, optional |-> {"account"}],
     Claim |-> [args |-> {}, state |-> {"attempts"}],
     WorkerDelete |-> [args |-> {"answer"}, state |-> {"op", "job"}, optional |-> {"account"}],
     LeaseExpiry |-> [args |-> {}, state |-> {"op", "job"}],
     OperatorRequeue |-> [args |-> {}, state |-> {"op", "job"}],
     OperatorCancel |-> [args |-> {}, state |-> {"op", "job", "cancelReq"}],
     RequestGuarded |-> [args |-> {}, state |-> {}, optional |-> {"rows"}],
     RequestRejected |-> [args |-> {}, state |-> {}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

SetOf(s) == {s[i] : i \in DOMAIN s}

\* A logged list of row tags equals the model's set.
LoggedSet(r, k, v) == k \in DOMAIN r => SetOf(r[k]) = v

LoggedSaga ==
    /\ Logged(logline.state, "op", op')
    /\ Logged(logline.state, "job", job')
    /\ Logged(logline.state, "account", account')

IsTick ==
    /\ IsEvent("Tick")
    /\ Tick
    /\ Logged(logline.state, "now", now')

IsLogin ==
    /\ IsEvent("Login")
    /\ Login
    /\ Logged(logline.state, "authAt", authAt')

IsEraseLock ==
    /\ IsEvent("EraseLock")
    /\ EraseLock

IsEraseProduct ==
    /\ IsEvent("EraseProduct")
    /\ EraseProduct
    /\ LoggedSet(logline.state, "deleted", eDeleted')

IsEraseCommit ==
    /\ IsEvent("EraseCommit")
    /\ EraseCommit
    /\ LoggedSaga
    /\ LoggedSet(logline.state, "rows", rows')

IsEraseCrash ==
    /\ IsEvent("EraseCrash")
    /\ EraseCrash
    /\ LoggedSet(logline.state, "rows", rows')

IsInline ==
    /\ IsEvent("Inline")
    /\ Inline(logline.args.answer)
    /\ LoggedSaga

IsClaim ==
    /\ IsEvent("Claim")
    /\ Claim
    /\ Logged(logline.state, "attempts", attempts')

IsWorkerDelete ==
    /\ IsEvent("WorkerDelete")
    /\ WorkerDelete(logline.args.answer)
    /\ LoggedSaga

IsLeaseExpiry ==
    /\ IsEvent("LeaseExpiry")
    /\ LeaseExpiry
    /\ LoggedSaga

IsOperatorRequeue ==
    /\ IsEvent("OperatorRequeue")
    /\ OperatorRequeue
    /\ LoggedSaga

IsOperatorCancel ==
    /\ IsEvent("OperatorCancel")
    /\ OperatorCancel
    /\ LoggedSaga
    /\ Logged(logline.state, "cancelReq", cancelReq')

IsRequestGuarded ==
    /\ IsEvent("RequestGuarded")
    /\ RequestGuarded
    /\ LoggedSet(logline.state, "rows", rows')

\* guard_subject rejected the request: a model stutter, but only while the
\* session is fenced. A request that waited on the erase's subject lock is
\* answered after the erase commits or rolls back.
IsRequestRejected ==
    /\ IsEvent("RequestRejected")
    /\ Requests = "guarded"
    /\ lockHeld = None
    /\ Fenced(authAt)
    /\ UNCHANGED vars

\* The model only compares timestamps, so a second silent tick in a row gives
\* a state that orders every stamp the same way as after the first. Allowing
\* a silent tick only while some stamp equals now keeps rejected traces from
\* searching every clock value up to MaxTime, and accepts the same traces.
SilentTick ==
    /\ now \in {authAt, erasedAt} \cup rows
    /\ Silent(Tick)

TraceNext ==
    \/ IsTick
    \/ SilentTick
    \/ IsLogin
    \/ IsEraseLock
    \/ IsEraseProduct
    \/ IsEraseCommit
    \/ IsEraseCrash
    \/ IsInline
    \/ IsClaim
    \/ IsWorkerDelete
    \/ IsLeaseExpiry
    \/ IsOperatorRequeue
    \/ IsOperatorCancel
    \/ IsRequestGuarded
    \/ IsRequestRejected

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
