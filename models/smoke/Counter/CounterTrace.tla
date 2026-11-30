---------------------------- MODULE CounterTrace -----------------------------
(* Trace spec for Counter: each line is an Inc with the logged value of x.
   Reset is the silent action between lines. *)
EXTENDS Counter

VARIABLE l

INSTANCE BaukitTrace WITH traceVars <- x, Schema <- [Inc |-> [args |-> {}, state |-> {"x"}]]

ASSUME TraceSchemaValid

IsInc ==
    /\ IsEvent("Inc")
    /\ Inc
    /\ Logged(logline.state, "x", x')

TraceNext == Silent(Reset) \/ IsInc

TraceSpec == Init /\ TraceCursorInit /\ [][TraceNext]_<<x, l>>
==============================================================================
