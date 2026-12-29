-------------------------- MODULE GrantRevokeTrace --------------------------
(* Trace spec for GrantRevoke. One line per request at the door, per write that
   committed or rolled back, per job that ran or was cancelled, and per change
   of the row. The log names the grant that a request used, and what became of
   the request. No grant has a selection yet, so a request touches all objects.
   See README.md. *)
EXTENDS GrantRevoke

VARIABLES l

TraceSchema ==
    [Check |-> [args |-> {"request"}, state |-> {"grant", "phase"}],
     Commit |-> [args |-> {"request"}, state |-> {"phase"}],
     RunJob |-> [args |-> {"request"}, state |-> {"phase"}],
     Change |-> [args |-> {"allowed"}, state |-> {}],
     Revoke |-> [args |-> {}, state |-> {}],
     Expire |-> [args |-> {}, state |-> {}],
     Reconnect |-> [args |-> {}, state |-> {"grant"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

IsCheck ==
    /\ IsEvent("Check")
    /\ Check(logline.args.request, Objects)
    /\ Logged(logline.state, "grant", grant'[logline.args.request])
    /\ Logged(logline.state, "phase", phase'[logline.args.request])

IsCommit ==
    /\ IsEvent("Commit")
    /\ Commit(logline.args.request)
    /\ Logged(logline.state, "phase", phase'[logline.args.request])

IsRunJob ==
    /\ IsEvent("RunJob")
    /\ RunJob(logline.args.request)
    /\ Logged(logline.state, "phase", phase'[logline.args.request])

IsChange == IsEvent("Change") /\ Change(logline.args.allowed)

IsRevoke == IsEvent("Revoke") /\ Revoke

IsExpire == IsEvent("Expire") /\ Expire

IsReconnect ==
    /\ IsEvent("Reconnect")
    /\ Reconnect
    /\ Logged(logline.state, "grant", cur')

TraceNext ==
    \/ IsCheck
    \/ IsCommit
    \/ IsRunJob
    \/ IsChange
    \/ IsRevoke
    \/ IsExpire
    \/ IsReconnect

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
=============================================================================
