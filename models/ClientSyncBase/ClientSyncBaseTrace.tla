------------------------- MODULE ClientSyncBaseTrace -------------------------
(* Trace spec for ClientSyncBase, fixed design. A property test in
   typescript/packages/data-contracts plays the server and gives its answers to
   createRevisionedWriteQueue in random order. The queue takes a conflict in two
   steps: it stops with the conflict on record, and it goes on when the product
   resets it. Until then it may still collect edits. The model has one step for
   both, so Reset is the Settle and Conflict changes only the variable conflict. *)
EXTENDS ClientSyncBase, Sequences

VARIABLES
    l,
    conflict \* revision of the conflict that stopped the queue, 0 for none

QueueState == {"base", "sent", "next", "conflict"}

TraceSchema ==
    [Edit |-> [args |-> {"edit"}, state |-> QueueState],
     ServerWrite |-> [args |-> {}, state |-> {"rev"}],
     Submit |-> [args |-> {"base", "edit"}, state |-> QueueState \cup {"rev"}],
     Lose |-> [args |-> {"edit"}, state |-> QueueState],
     Settle |-> [args |-> {"edit", "rev"}, state |-> QueueState],
     Conflict |-> [args |-> {"edit", "rev"}, state |-> QueueState],
     Reset |-> [args |-> {}, state |-> QueueState]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

\* A queue that a conflict stopped has nothing in flight. It holds the refused edit
\* or the newer one that replaced it.
QueueShows ==
    /\ Logged(logline.state, "conflict", conflict')
    /\ Logged(logline.state, "base", base')
    /\ Logged(logline.state, "sent", IF conflict' = 0 THEN sent' ELSE 0)
    /\ Logged(logline.state, "next", IF conflict' = 0 THEN next' ELSE Max(sent', next'))

IsEdit ==
    /\ IsEvent("Edit")
    /\ Edit
    /\ UNCHANGED conflict
    /\ Logged(logline.args, "edit", made')
    /\ QueueShows

IsServerWrite ==
    /\ IsEvent("ServerWrite")
    /\ ServerWrite
    /\ UNCHANGED conflict
    /\ Logged(logline.state, "rev", rev')

IsSubmit ==
    /\ IsEvent("Submit")
    /\ conflict = 0
    /\ Submit
    /\ UNCHANGED conflict
    /\ Logged(logline.args, "edit", sent')
    /\ Logged(logline.args, "base", base)
    /\ Logged(logline.state, "rev", rev')
    /\ QueueShows

\* The answer stays in flight for ever. The queue has to keep the edit as sent.
IsLose ==
    /\ IsEvent("Lose")
    /\ sent = logline.args.edit
    /\ UNCHANGED <<vars, conflict>>
    /\ QueueShows

AnswerInTrace(accepted) ==
    {a \in answers : /\ a.id = logline.args.edit
                     /\ a.id = sent
                     /\ a.rev = logline.args.rev
                     /\ a.accepted = accepted}

IsSettle ==
    /\ IsEvent("Settle")
    /\ \E answer \in AnswerInTrace(TRUE) : Settle(answer, FALSE)
    /\ UNCHANGED conflict
    /\ QueueShows

IsConflict ==
    /\ IsEvent("Conflict")
    /\ \E answer \in AnswerInTrace(FALSE) : conflict' = answer.rev
    /\ UNCHANGED vars
    /\ QueueShows

IsReset ==
    /\ IsEvent("Reset")
    /\ \E answer \in answers :
           /\ answer.id = sent
           /\ answer.rev = conflict
           /\ ~answer.accepted
           /\ Settle(answer, TRUE)
    /\ conflict' = 0
    /\ QueueShows

TraceNext ==
    \/ IsEdit
    \/ IsServerWrite
    \/ IsSubmit
    \/ IsLose
    \/ IsSettle
    \/ IsConflict
    \/ IsReset

TraceInit == Init /\ conflict = 0 /\ TraceCursorInit
TraceSpec == TraceInit /\ [][TraceNext]_<<vars, conflict, l>>
==============================================================================
