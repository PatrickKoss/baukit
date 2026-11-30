----------------------------- MODULE BaukitTrace -----------------------------
(* Trace validation library for the baukit models, adapted from
   templates/TraceSpec.tla in tracevalidation/trace_validation_tools
   (MIT License, Copyright (c) 2023 lbinria), which follows Cirstea, Kuppe,
   Loillier and Merz, "Validating Traces of Distributed Programs Against TLA+
   Specifications" (2024).

   A trace spec instantiates this module with its own variables:
       VARIABLES l, ticked
       INSTANCE BaukitTrace WITH traceVars <- vars

   Every trace line takes two TLC steps. The first is silent: the model may
   take one action the code does not log (lease expiry, for example) or
   stutter. The second must match the line at the cursor  l  . Both steps
   always happen, so a behavior that matched n lines is 2n+1 states deep and
   the postcondition can read acceptance from the diameter. *)
EXTENDS Naturals, Sequences, TLC, Json, IOUtils

VARIABLES
    l,          \* cursor: index of the next trace line to match
    ticked,     \* TRUE once the silent step before line l was taken
    traceVars   \* the model's variables, substituted by the trace spec

TracePath ==
    IF "TRACE" \in DOMAIN IOEnv THEN IOEnv.TRACE ELSE "trace.ndjson"

Trace == ndJsonDeserialize(TracePath)

logline == Trace[l]

TraceCursorInit == l = 1 /\ ticked = FALSE

\* The line at the cursor carries event e. The caller conjoins the action.
IsEvent(e) ==
    /\ l \in 1..Len(Trace)
    /\ ticked
    /\ logline.v = 1
    /\ logline.event = e
    /\ l' = l + 1
    /\ ticked' = FALSE

\* The silent step before each line: A, an action the code does not log, or
\* a stutter of the model variables.
Silent(A) ==
    /\ l \in 1..Len(Trace)
    /\ ~ticked
    /\ ticked' = TRUE
    /\ UNCHANGED l
    /\ A \/ UNCHANGED traceVars

\* Logged key k of record r, if present, equals v.
Logged(r, k, v) == k \in DOMAIN r => r[k] = v

TraceView == <<traceVars, l, ticked>>

\* Stops TLC once a behavior has matched every line (with the depth-first
\* queue, -Dtlc2.tool.queue.IStateQueue=StateDeque, that is usually early).
TraceTermination == l = Len(Trace) + 1 => TLCSet("exit", TRUE)

\* Invariant for diagnosis: violated once the cursor reaches the line given in
\* the TRACE_STOP_AT environment variable, so TLC prints (and -dumpTrace
\* writes) a behavior that matched every line before it.
TraceCursorBeforeStop ==
    "TRACE_STOP_AT" \in DOMAIN IOEnv => ToString(l) # IOEnv.TRACE_STOP_AT

TraceAccepted ==
    LET d == TLCGet("stats").diameter
        line == (d - 1) \div 2 + 1
    IN IF d = 2 * Len(Trace) + 1 THEN TRUE
       ELSE Print(<<"Failed matching the trace to (a prefix of) a behavior at line",
                    line, Trace[line]>>, FALSE)
==============================================================================
