---------------------------- MODULE ClientSyncTrace ----------------------------
(* Trace spec for ClientSync, fixed design. One trace is one device and one row
   of a conformance case. The kit does not say which device a pull belongs to,
   so Fetch and Download are silent. A device may leave a newer row out while its edit is
   pending: that is safe when its server answers the repeated edit with the
   row, and the conformance case for a lost answer checks the outcome. *)
EXTENDS ClientSync, Sequences

VARIABLES l

AnySkip == BOOLEAN

LocalState == {"kept", "local", "local_time", "pending"}

TraceSchema ==
    [Edit |-> [args |-> {"change", "time", "value"}, state |-> LocalState],
     ServerWrite |-> [args |-> {"time", "value"}, state |-> {}],
     Submit |-> [args |-> {"changes"}, state |-> {"server", "server_time"}],
     Settle |-> [args |-> {"changes"}, state |-> LocalState],
     ApplyPage |-> [args |-> {}, state |-> LocalState],
     Rollback |-> [args |-> {}, state |-> LocalState],
     Reset |-> [args |-> {}, state |-> LocalState],
     Swap |-> [args |-> {}, state |-> LocalState],
     PurgeTombstone |-> [args |-> {}, state |-> {}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

Elements(list) == {list[i] : i \in DOMAIN list}

\* The row, the outbox and whether the row is kept aside, read back from the device after the call.
DeviceShows ==
    /\ Logged(logline.state, "local", local'.value)
    /\ Logged(logline.state, "local_time", local'.time)
    /\ "pending" \in DOMAIN logline.state =>
           Elements(logline.state.pending) = Ids(outbox')
    /\ Logged(logline.state, "kept", IF kept' = NothingKept THEN 0 ELSE 1)

IsEdit ==
    /\ IsEvent("Edit")
    /\ \E coalesce \in BOOLEAN, shown \in BOOLEAN :
           Edit(logline.args.change, logline.args.time, logline.args.value, coalesce, shown)
    /\ DeviceShows

IsServerWrite ==
    /\ IsEvent("ServerWrite")
    /\ ServerWrite(logline.args.time, logline.args.value)

IsSubmit ==
    /\ IsEvent("Submit")
    /\ LET changes == Elements(logline.args.changes)
           edits == {e \in outbox : e.id \in changes}
       IN  /\ Ids(edits) = changes
           /\ \E rowOnReplay \in BOOLEAN : Submit(edits, rowOnReplay)
    /\ Logged(logline.state, "server", server'.value)
    /\ Logged(logline.state, "server_time", server'.time)

IsSettle ==
    /\ IsEvent("Settle")
    /\ \E answer \in answers, skip \in PendingSkips, refuse \in BOOLEAN :
           /\ answer.ids = Elements(logline.args.changes)
           /\ Settle(answer, skip, refuse)
    /\ DeviceShows

SilentFetch == \E complete \in BOOLEAN : Silent(Fetch(complete))

IsApplyPage ==
    /\ IsEvent("ApplyPage")
    /\ \/ \E skip \in PendingSkips, refuse \in BOOLEAN : ApplyPage(skip, refuse)
       \/ page = NoPage /\ cursor = 0 /\ UNCHANGED vars
    /\ DeviceShows

IsRollback ==
    /\ IsEvent("Rollback")
    /\ Rollback
    /\ DeviceShows

IsReset ==
    /\ IsEvent("Reset")
    /\ Reset
    /\ DeviceShows

SilentDownload == Silent(Download)

IsSwap ==
    /\ IsEvent("Swap")
    /\ \/ \E refuse \in BOOLEAN : Swap(refuse)
       \/ download = NoDownload /\ rev = 0 /\ UNCHANGED vars
    /\ DeviceShows

IsPurgeTombstone ==
    /\ IsEvent("PurgeTombstone")
    /\ PurgeTombstone

TraceNext ==
    \/ IsEdit
    \/ IsServerWrite
    \/ IsSubmit
    \/ IsSettle
    \/ SilentFetch
    \/ IsApplyPage
    \/ IsRollback
    \/ IsReset
    \/ SilentDownload
    \/ IsSwap
    \/ IsPurgeTombstone

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
